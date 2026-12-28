# Building Knit Spool for Windows

GitHub Actions builds everything on `windows-latest` (see `.github/workflows/build.yml`), installs
the service for real, checks it, then builds the NSIS installer and installs and uninstalls that.

Locally on Windows: JDK 21, Rust, Node.

```powershell
./packaging/fetch-spool.ps1      # pinned in packaging/spool-version.txt and spool-sha256.txt
./packaging/build-runtime.ps1    # jlink runtime from packaging/runtime-modules.txt
node packaging/third-party-notices.js  # license texts, into build/licenses
cargo build --release -p ksw-service
copy target\release\knit-spool-service.exe app\src-tauri\binaries\knit-spool-service-x86_64-pc-windows-msvc.exe
npm ci --ignore-scripts --prefix packaging/tauri-cli
cd app; ..\packaging\tauri-cli\node_modules\.bin\tauri.ps1 build
```

The service can also run in the foreground on Linux for development, with `knit-spool-service console`.

To bundle a newer spool release, change `packaging/spool-version.txt` and `packaging/spool-sha256.txt`
together. The checksum is in the `SHA256SUMS` of the upstream release.

The Spool update workflow looks for a new upstream release every day. For a release's first week, it
installs the newest published app and has it update to that release. It fails if the spool, the
settings or stored messages don't survive. You can also run it by hand.

Builds aren't signed. Only the Release workflow signs an installer, after it has been built and
tested.

## Build tools

The workflow's actions are pinned to exact commits, and the Tauri CLI to an exact version with
checksums in `packaging/tauri-cli/package-lock.json`. Rust libraries are pinned in `Cargo.lock`.
Dependabot opens a pull request when there are updates. Check that the build passes before you merge
one.
