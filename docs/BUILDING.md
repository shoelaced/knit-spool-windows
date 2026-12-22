# Building Knit Spool for Windows

GitHub Actions builds everything on `windows-latest` (see `.github/workflows/build.yml`), installs
the service for real, checks it, then builds the NSIS installer and installs and uninstalls that.

Locally on Windows: JDK 21, Rust, Node.

```powershell
./packaging/fetch-spool.ps1      # pinned in packaging/spool-version.txt, checksum-verified
./packaging/build-runtime.ps1    # jlink runtime from packaging/runtime-modules.txt
cargo build --release -p ksw-service
copy target\release\knit-spool-service.exe app\src-tauri\binaries\knit-spool-service-x86_64-pc-windows-msvc.exe
npm ci --ignore-scripts --prefix packaging/tauri-cli
cd app; ..\packaging\tauri-cli\node_modules\.bin\tauri.ps1 build
```

The service can also run in the foreground on Linux for development, with `knit-spool-service console`.

## Build tools

The workflow's actions are pinned to exact commits, and the Tauri CLI to an exact version with
checksums in `packaging/tauri-cli/package-lock.json`. Dependabot opens a pull request when there are
updates. Check that the build passes before you merge one.

## Releases

Set the version in the root `Cargo.toml`, then push a matching `vX.Y.Z` tag. GitHub Actions drafts
a release with the installer, its checksums and the app's update file. Publish the draft when it's
ready.
