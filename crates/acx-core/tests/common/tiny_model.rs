//! A language model of a few kilobytes, which llama.cpp loads like any other. Its weights
//! are zeros, so it has no preference for any token: only useful with a grammar.

const STRING: u32 = 8;
const ARRAY: u32 = 9;
const U32: u32 = 4;
const I32: u32 = 5;
const F32: u32 = 6;

const WIDTH: u64 = 32;
const TOKENS: u64 = 3 + 256;

fn string(out: &mut Vec<u8>, text: &str) {
    out.extend((text.len() as u64).to_le_bytes());
    out.extend(text.as_bytes());
}

/// The bytes of a GGUF file.
pub fn gguf() -> Vec<u8> {
    let mut values = Vec::new();
    let mut count = 0u64;
    let mut value = |key: &str, kind: u32, bytes: &[u8]| {
        string(&mut values, key);
        values.extend(kind.to_le_bytes());
        values.extend(bytes);
        count += 1;
    };
    let text = |text: &str| {
        let mut out = Vec::new();
        string(&mut out, text);
        out
    };
    let array = |kind: u32, items: Vec<u8>| {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend(TOKENS.to_le_bytes());
        out.extend(items);
        out
    };
    value("general.architecture", STRING, &text("llama"));
    for (key, number) in [
        ("llama.context_length", 4096),
        ("llama.embedding_length", WIDTH as u32),
        ("llama.block_count", 1),
        ("llama.feed_forward_length", WIDTH as u32),
        ("llama.attention.head_count", 2),
        ("llama.rope.dimension_count", 16),
        ("tokenizer.ggml.unknown_token_id", 0),
        ("tokenizer.ggml.bos_token_id", 1),
        ("tokenizer.ggml.eos_token_id", 2),
    ] {
        value(key, U32, &number.to_le_bytes());
    }
    value("llama.attention.layer_norm_rms_epsilon", F32, &1e-5f32.to_le_bytes());
    value("tokenizer.ggml.model", STRING, &text("llama"));
    // One token for each byte, and the special ones.
    let names = ["<unk>", "<s>", "</s>"].map(String::from).into_iter();
    let names = names.chain((0..256).map(|byte| format!("<0x{byte:02X}>")));
    value("tokenizer.ggml.tokens", ARRAY, &array(STRING, names.flat_map(|name| text(&name)).collect()));
    let zeros = (0..TOKENS).flat_map(|_| 0f32.to_le_bytes()).collect();
    value("tokenizer.ggml.scores", ARRAY, &array(F32, zeros));
    let kinds = [2i32, 3, 3].into_iter().chain((0..256).map(|_| 6));
    value("tokenizer.ggml.token_type", ARRAY, &array(I32, kinds.flat_map(i32::to_le_bytes).collect()));

    let square = vec![WIDTH, WIDTH];
    let mut tensors = vec![
        ("token_embd".to_owned(), vec![WIDTH, TOKENS]),
        ("output_norm".to_owned(), vec![WIDTH]),
        ("output".to_owned(), vec![WIDTH, TOKENS]),
    ];
    for name in ["attn_norm", "ffn_norm"] {
        tensors.push((format!("blk.0.{name}"), vec![WIDTH]));
    }
    for name in ["attn_q", "attn_k", "attn_v", "attn_output", "ffn_gate", "ffn_down", "ffn_up"] {
        tensors.push((format!("blk.0.{name}"), square.clone()));
    }

    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend((tensors.len() as u64).to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend(values);
    let mut offset = 0u64;
    for (name, shape) in &tensors {
        string(&mut out, &format!("{name}.weight"));
        out.extend((shape.len() as u32).to_le_bytes());
        out.extend(shape.iter().flat_map(|n| n.to_le_bytes()));
        out.extend(0u32.to_le_bytes()); // F32
        out.extend(offset.to_le_bytes());
        // All sizes are multiples of the alignment, 32 bytes.
        offset += shape.iter().product::<u64>() * 4;
    }
    out.resize(out.len().next_multiple_of(32) + offset as usize, 0);
    out
}
