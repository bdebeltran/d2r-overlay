# Release qualification

The Linux package targets amd64 on Pop!_OS 24.04 with COSMIC Wayland. Its GTK launcher is `stata-companion`. Builds made with `bash scripts/build-deb.sh --with-tauri` also provide `stata-companion-tauri` for local PNG analysis and portal capture. The package includes the recognition models and uses system GTK, GStreamer, PipeWire and, for Tauri, WebKitGTK.

## Validation without Diablo running

| Check | Procedure and evidence |
| --- | --- |
| Capture revocation | Run `python3 -B -m unittest discover -s scripts/tests` with the system PyGObject Python. The integration test delivers `Session.Closed` over a private D-Bus connection during a synthetic GStreamer capture and verifies pipeline and socket teardown. |
| Debian compatibility | Run `bash scripts/check-deb.sh PACKAGE.deb` for an extracted bundle, or `bash scripts/check-deb-lifecycle.sh OLD.deb NEW.deb` to check installation, inference, upgrade, rollback and purge in Ubuntu 24.04. |
| Windows build | The validation workflow tests the shared Rust crates and builds the MSVC desktop executable on Windows. |
| Release files | The validation workflow produces a Debian package, its corresponding Git source archive and a checksum for each. The package includes the project license, ONNX Runtime notices and the Rust crate notices for its selected binaries. |

## Desktop and production acceptance

The COSMIC companion has passed real fullscreen recognition, the vendor-tooltip check, and stopping capture when the session locks on the development host. The clean Pop!_OS installation, operating-system revocation from a real desktop control, GTK panel visibility during locking, and native Windows gameplay need separate desktop evidence. Populated market rows also need a production response with asking prices or recent sales.

Use the package and source archive from the same validation run when preparing distribution. Keep the tested commit, package version, checksums and compatibility results with the release.
