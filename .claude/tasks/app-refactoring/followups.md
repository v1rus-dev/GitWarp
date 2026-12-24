# Follow-ups — app-refactoring

- F4 (from M1.S8): `trusted_hosts_in` in `crates/git-core/src/ssh.rs` runs one `ssh-keygen` per `known_hosts` line, 1.2 s for 300 hosts (audit G10). It only slows the SSH settings page. Fix: pick the shown line per host first, or fingerprint the file in one call.

## From the M1 review
- Forget keeps `@cert-authority` and `@revoked` rows without saying so (`crates/git-core/src/ssh.rs`, `forget_host_in`).
- The per-session host cache survives Forget, so the next job skips the fingerprint dialog and ssh asks its raw question (`crates/app/src/network_ops.rs`, `settings_ui/ssh.rs`). Fix: clear the cache after `forget_host`.
- The fallback fingerprint (first 16 characters of the blob) is the same for every Ed25519 key; its line can still be approved (`ssh.rs`, `fallback_fingerprints`). Fix: return an error instead.
- Replacing or forgetting a host turns a symlinked `known_hosts` into a regular file (older behaviour, `ssh-keygen -R` does it too).
- The `known_hosts` lock does not cover other processes and the draft name is fixed (`ssh.rs`, `replace_host_key_in`).
- With whitespace hidden, staging a whole hunk can fail with `patch does not apply`, while the `WhitespaceIgnored` text suggests whole hunks (`status.rs`, `ensure_exact`).
- Conflict markers read `refs/heads/x` when a branch merged by full ref shares its name with a tag (`ops.rs`, `merge`).
- No test covers `logs/refs` being reported as STASH for a late folder (`repo_watch.rs`, `kinds_of_new_folder`).
