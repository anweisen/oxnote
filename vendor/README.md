# zbus 5.19.0

This is the crates.io source for `zbus` 5.19.0, used by the Linux desktop shell through GPUI. Its upstream
revision is recorded in `zbus/.cargo_vcs_info.json` and its MIT license is in `zbus/LICENSE`.

The backport for [RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724) discards unrecognized
header field codes and masks unrecognized header flags at deserialization. The workspace patch resolves
the existing dependency to this local copy. `cargo deny` checks registry releases for advisories.
The daily `cargo xtask pins` audit checks this copy against OSV and recognizes only this backported advisory.

Remove this copy, its workspace patch and the matching audit and CI entries when the Linux desktop dependency
graph can use `zbus` 6.9.0 or later.
