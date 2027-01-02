//! Finds models on Hugging Face.

use reqwest::{StatusCode, Url};
use serde::Deserialize;

use super::FoundModel;
use crate::{Error, Result};

const SITE: &str = "https://huggingface.co";

/// What a link names.
#[derive(Debug, PartialEq)]
struct Link {
    repo: String,
    revision: String,
    /// A file or a folder. Empty for the whole repository.
    path: String,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    #[serde(default)]
    size: u64,
}

/// The models that `link` leads to, which can be of a repository, a folder or a file.
pub async fn find(link: &str) -> Result<Vec<FoundModel>> {
    let link = parse(link)?;
    let failed = |e: reqwest::Error| Error::Download(e.to_string());
    let mut url = Url::parse(&format!("{SITE}/api/models/{}/tree", link.repo)).expect("a URL");
    url.path_segments_mut().expect("has a path").push(&link.revision);
    url.query_pairs_mut().append_pair("recursive", "true");
    let client = reqwest::Client::builder()
        .user_agent(concat!("acx-core/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(failed)?;
    let response = client.get(url).send().await.map_err(failed)?;
    match response.status() {
        // The same for a repository that does not exist and for a private one.
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
            return Err(Error::NotFound(format!("a public repository `{}`", link.repo)));
        }
        _ => {}
    }
    let entries: Vec<Entry> = async { response.error_for_status()?.json().await }
        .await
        .map_err(failed)?;
    let found = models(&link, entries);
    if found.is_empty() {
        let message = format!("a model in one GGUF file at `{}`", link.repo);
        return Err(Error::NotFound(message));
    }
    Ok(found)
}

fn parse(link: &str) -> Result<Link> {
    let link = link.trim();
    let invalid = || {
        let message = format!("`{link}` is not a link to a model on Hugging Face");
        Error::InvalidArgument(message)
    };
    // `owner/repo`, as the site shows and copies it.
    let url = match link.contains("://") {
        true => Url::parse(link),
        false if link.starts_with("huggingface.co/") => Url::parse(&format!("https://{link}")),
        false => Url::parse(&format!("{SITE}/{link}")),
    };
    let url = url.map_err(|_| invalid())?;
    if !matches!(url.host_str(), Some("huggingface.co" | "www.huggingface.co" | "hf.co")) {
        return Err(invalid());
    }
    let parts: Vec<String> = url
        .path_segments()
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .map(decoded)
        .collect();
    let valid = |part: &String| {
        part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !part.starts_with('.')
    };
    let (repo, rest) = match parts.as_slice() {
        // Other kinds of repositories.
        [kind, ..] if ["datasets", "spaces", "collections", "docs"].contains(&kind.as_str()) => {
            return Err(invalid());
        }
        [owner, repo, rest @ ..] if valid(owner) && valid(repo) => (format!("{owner}/{repo}"), rest),
        _ => return Err(invalid()),
    };
    let (revision, path) = match rest {
        [view, revision, path @ ..] if ["tree", "blob", "resolve"].contains(&view.as_str()) => {
            (revision.clone(), path.join("/"))
        }
        _ => ("main".to_owned(), String::new()),
    };
    Ok(Link { repo, revision, path })
}

fn decoded(part: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = part.as_bytes();
    while let [first, tail @ ..] = rest {
        let hex = tail.get(..2).and_then(|hex| std::str::from_utf8(hex).ok());
        let byte = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok());
        (rest, _) = match byte.filter(|_| *first == b'%') {
            Some(byte) => (&tail[2..], bytes.push(byte)),
            None => (tail, bytes.push(*first)),
        };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn models(link: &Link, entries: Vec<Entry>) -> Vec<FoundModel> {
    let wanted = |path: &str| {
        let below = path.strip_prefix(&link.path);
        below.is_some_and(|below| link.path.is_empty() || below.is_empty() || below.starts_with('/'))
    };
    entries
        .into_iter()
        .filter(|entry| wanted(&entry.path))
        .filter_map(|entry| {
            let name = entry.path.rsplit('/').next()?;
            let (name, kind) = name.rsplit_once('.')?;
            if !kind.eq_ignore_ascii_case("gguf") || is_part(name) {
                return None;
            }
            let mut url = Url::parse(&format!("{SITE}/{}/resolve", link.repo)).expect("a URL");
            url.path_segments_mut()
                .expect("has a path")
                .push(&link.revision)
                .extend(entry.path.split('/'));
            Some(FoundModel {
                name: name.to_owned(),
                url: url.into(),
                size: entry.size,
            })
        })
        .collect()
}

/// Whether a file is no model by itself: one of several, such as `x-00001-of-00003`, or
/// what a model needs beside its own file to see or hear.
fn is_part(name: &str) -> bool {
    let mut end = name.rsplit('-');
    let number = |part: Option<&str>| {
        part.is_some_and(|p| p.len() == 5 && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let split = number(end.next()) && end.next() == Some("of") && number(end.next());
    split || name.to_lowercase().contains("mmproj")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(repo: &str, revision: &str, path: &str) -> Link {
        Link { repo: repo.into(), revision: revision.into(), path: path.into() }
    }

    #[test]
    fn links_to_models_are_understood() {
        for (text, expected) in [
            ("https://huggingface.co/unsloth/Qwen3.5-2B-GGUF", link("unsloth/Qwen3.5-2B-GGUF", "main", "")),
            (" unsloth/Qwen3.5-2B-GGUF ", link("unsloth/Qwen3.5-2B-GGUF", "main", "")),
            ("huggingface.co/a/b/", link("a/b", "main", "")),
            ("https://huggingface.co/a/b/tree/v1/Q4%20K", link("a/b", "v1", "Q4 K")),
            ("https://huggingface.co/a/b/blob/main/x/y.gguf", link("a/b", "main", "x/y.gguf")),
            ("https://hf.co/a/b/resolve/main/y.gguf?download=true", link("a/b", "main", "y.gguf")),
        ] {
            assert_eq!(parse(text).unwrap(), expected, "{text}");
        }
        for text in ["", "x", "https://example.com/a/b", "https://huggingface.co/datasets/a/b", "../a", "https://huggingface.co/a%2Fb/c"] {
            assert!(matches!(parse(text), Err(Error::InvalidArgument(_))), "{text}");
        }
    }

    #[test]
    fn only_whole_models_are_listed() {
        let paths = [
            "README.md", "a-Q4.gguf", "a-00001-of-00002.gguf", "mmproj-F16.gguf", "BF16/b 1.GGUF",
            "BF160/c.gguf",
        ];
        let found = |path: &str| {
            let entries = paths.map(|path| Entry { path: path.into(), size: 5 });
            let found = models(&link("o/r", "main", path), entries.into());
            found.into_iter().map(|m| (m.name, m.url)).collect::<Vec<_>>()
        };
        let one = |name: &str, path: &str| {
            (name.to_owned(), format!("https://huggingface.co/o/r/resolve/main/{path}"))
        };
        let (a, b) = (one("a-Q4", "a-Q4.gguf"), one("b 1", "BF16/b%201.GGUF"));
        assert_eq!(found(""), [a.clone(), b.clone(), one("c", "BF160/c.gguf")]);
        assert_eq!(found("a-Q4.gguf"), [a]);
        assert_eq!(found("BF16"), [b]);
    }

    #[tokio::test]
    #[ignore = "asks Hugging Face"]
    async fn a_repository_is_listed() {
        let found = find("unsloth/Qwen3.5-2B-GGUF").await.unwrap();
        let model = found.iter().find(|m| m.name == "Qwen3.5-2B-Q4_K_M").unwrap();
        assert!(model.size > 1_000_000_000);
        assert_eq!(model.url, super::super::LlmConfig::default_model().url.replace("4B", "2B"));
        assert!(matches!(find("unsloth/there-is-none").await, Err(Error::NotFound(_))));
    }
}
