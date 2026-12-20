# M17 Logo and app icons

1. M17-1. Compare both resolved SVGs with the reviewed geometry and palettes. Inspect at 16, 24, 32, 48 and
   512 px on light and dark surfaces. Keep the original drafts outside version control.
2. M17-2. Run `cargo test -p oxnote-icons` and `cargo icons --check`. In a disposable checkout, delete the
   outputs, regenerate and compare bytes. Alter one file and confirm the check fails without rewriting it.
3. M17-3. Build with `PROFILE=release sh scripts/build-web.sh`. Run the web smoke test with its CI fixture.
   Check the web zip for both referenced SVGs and the absence of the test directory.
4. M17-4. Build the Windows and Linux release binaries with the release workflow commands. Inspect Windows
   resources with `scripts/check-windows-icon.ps1` and check Explorer at small and large sizes. Install the Linux
   zip per the README and check the launcher and window grouping on X11 and Wayland.
5. M17-5. Run `cargo xtask ci`. Review the artwork, archive contents and remaining platform checks together.
   Keep the source, generated assets, tests and consumers together for publication after approval.
