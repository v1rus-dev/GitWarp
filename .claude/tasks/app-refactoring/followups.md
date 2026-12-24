# Follow-ups — app-refactoring

- F4 (from M1.S8): `trusted_hosts_in` in `crates/git-core/src/ssh.rs` runs one `ssh-keygen` per `known_hosts` line, 1.2 s for 300 hosts (audit G10). It only slows the SSH settings page. Fix: pick the shown line per host first, or fingerprint the file in one call.
