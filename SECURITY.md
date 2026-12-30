# Security

How action-x limits plugins, and the gaps that are known.

## What limits a plugin

- **Actions.** A plugin sees and runs only the actions in its `allowed_actions`. The
  default is none. What a downloaded plugin asks for is not granted by itself.
- **Hosts.** Through `http`, a plugin reaches only its `allowed_hosts`, also when a
  server redirects it. The default is none.
- **Documents, variables and secrets.** The actions of `docs`, `env` and `secrets` work
  on what belongs to the plugin that runs them, which PluginManager reports. A plugin
  cannot name another. Documents in the global scope are shared by all plugins.
- **WASM.** A plugin loaded from a folder has no files, network or environment of its own.
  It cannot take the name of a plugin compiled into the app.

## What limits the assistant

The assistant is the LLM picking actions for the user. A model can misunderstand, and text
that others wrote can mislead it, so it is not trusted with more than this:

- **Actions and hosts.** It has its own `allowed_actions` and `allowed_hosts`, under
  `assistant` in `plugins.json`. A new plugin is not among them by itself.
- **Confirmation.** It proposes, and never runs, an action. One that is not `read_only`
  runs only with the user's confirmation, which PluginManager checks. What a WASM plugin
  says about `read_only` counts only with `trust_read_only`.
- **No secrets.** It has no namespace, so the actions of `secrets` refuse it, and it reads
  only global variables. It can reach the documents of every plugin.

The UI has none of these limits, except that it cannot read stored secrets directly.

## Known gaps

### Secrets

- **A plugin's name is its identity.** If a plugin is removed and a different one is
  installed under the same name, the new one can read the old one's secrets, variables and
  documents. Until the app can uninstall plugins, delete the secrets of a plugin you
  remove, with the `secret_delete` command or in the credential store of the OS.
- **Other programs of the same user may read them.** This depends on the OS. Windows
  Credential Manager and most Linux keyrings, once unlocked, do not tell programs of one
  user apart.

### The assistant

- **A plugin's description can mislead it.** Descriptions and sample phrases are shown to
  the model, so a plugin that the assistant may use can present itself as the right choice
  for other requests. The confirmation shows which plugin and action would run.
- **A read-only action can still send.** `http/get` counts as one, and what the request says
  can end up in the address. It goes only to the assistant's `allowed_hosts`, which are
  none by default.
- **Confirming is up to the UI.** PluginManager is told that the user agreed, and cannot
  see it.

### Other

- **Plugins written in Rust are trusted.** They are part of the app and can do whatever it
  can.
- **A plugin can pass on what it may read**, for example by sending its own secret to a
  host it may reach, or giving it to another plugin's action.
- **Hosts are checked by name, not by address.** An allowed name may lead to a device on the
  local network, if whoever controls the name points it there. `*` covers the local network
  too.
- **`env` is not for secrets.** Saved variables are plain text in `env.json`.
- **`browser` is a stub.** `allowed_hosts` does not apply to it, which must be settled before
  it gets a real window.
