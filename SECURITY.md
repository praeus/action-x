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
