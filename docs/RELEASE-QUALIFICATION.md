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

- **Pop!_OS 24.04 COSMIC Wayland, amd64.** The installed GitHub Actions package recognized The Oculus in fullscreen Diablo on the development host. A fresh System76 live-ISO KVM guest installed the same package through APT. The stock ISO advertised zero ScreenCast sources. After updating the guest COSMIC desktop and portal and restarting the guest user services, the installed companion captured a generated fullscreen window and displayed No tooltip found.
- **Capture teardown.** A real COSMIC lock dismissed the mapped GTK demo panel and removed the capture socket. With the monitor connected, removing the companion's specific live PipeWire source disabled the shortcut. Fresh picker approval restored capture. The COSMIC panel Stop Sharing control remains unverified.
- **Stata.gg.** The installed GTK companion matched the public Small Charm of Good Luck listing in RotW Softcore Ladder and displayed its 1 Lem asking price. The live response contained zero sales. The local mock covered recent-sale rendering.
- **Windows.** The native MSVC build and shared tests passed. Live Diablo gameplay remains unverified. [GitHub Actions run](https://github.com/bdebeltran/d2r-overlay/actions/runs/50710503325)

## Distribution

The COSMIC preview promotes the exact tested Debian package from commit `9f2f1fa3074c8c8eac3da79cde4d7193466df5c1`. It retains Debian version `0.0.0~ci`. Publish it together with the corresponding source archive, checksums and the compatibility notes. The package includes the project license, ONNX Runtime notices and the Rust crate notices.
