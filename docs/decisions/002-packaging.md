# Decision 002: packaging tool

**Status: decided on 2026-11-22: `cargo-packager`.**

Recommendation: **`cargo-packager` 0.11.8** across all three platforms (NSIS, AppImage, dmg, and `.app`), complemented by two manual commands on macOS (zip and ad-hoc signing). Fallback: NSIS, `linuxdeploy`/`appimagetool`, and macOS scripts called directly.

Document written on 2026-11-22, without installing or packaging anything. No tool was executed: every cell comes from reading the source code or documentation of the exact version (links at the end of the document).

Legend: **V** = verified in the cited source or documentation (reference in brackets). **D** = deduced, not confirmed by execution or explicit text. **NF** = not found in the documentation read.

## Target from the original (verified facts)
Riff 44.1.1, `electron-builder` 26:
- Windows: NSIS x64, `oneClick: false`, `perMachine: false`, user-selectable install directory, `deleteAppDataOnUninstall: false`.
- Linux: AppImage x64, category `AudioVideo`.
- macOS: dmg and zip, x64 and arm64, `identity: null`, `hardenedRuntime: false`, ad-hoc signing via script.
- Artifact name `${name}-${version}-${os}-${arch}.${ext}`, identifier `io.github.rootscripts.riff`, updates via `electron-updater`.

riff-rs constraints: on-demand update with minisign verification performed by the application, draft-only releases, actions pinned by SHA, `contents: write` restricted to the publish job, zero telemetry.

## Repository state affecting packaging (verified, `7984840`)
- Binary: `[[bin]] riff-app` in `crates/riff-app/Cargo.toml`. Version `0.1.0` in `[workspace.package]`, license `MIT`. No `description`, `authors`, or `repository` fields in the workspace (D: some tools require them, see cargo-dist).
- Icons: a single file, `crates/riff-app/assets/icon-512.png` (512x512 PNG, RGBA, 48,345 bytes). No `.ico`, no `.icns`, no 1024 px. The original uses `icon-1024.png` for macOS (spec).
- No `build.rs` and no Windows resource crate (`winresource`, `embed-resource`): D, the `.exe` has no embedded icon. None of the tools below solves this; it is separate work (`build.rs` and `.ico`).
- CI: `.github/workflows/ci.yml`, `permissions: contents: read`, actions pinned by SHA (`actions/checkout`, `Swatinem/rust-cache`, `taiki-e/install-action`, `actions/upload-artifact`), matrix `ubuntu-latest`, `windows-latest`, `macos-latest`. No explicit macOS x64 or arm64 targets: `macos-latest` only (D: arm64 today, x64 to be added).

## Candidates and dates (crates.io and GitHub, recorded 2026-11-22)
| Tool | Latest version | Date | License | Repository: last activity |
|---|---|---|---|---|
| `cargo-packager` | 0.11.8 [C1] | 2025-11-27 | Apache-2.0 OR MIT [C1] | commits up to 2026-11-19, non-archived repo, 36 open issues (including PRs) [G1] |
| `cargo-wix` | 0.3.9 [C2] | 2025-03-13 | MIT/Apache-2.0 [C2] | latest commits: dependency version bumps, 2026-07-17 [G2] |
| `cargo-dist` (`dist` command) | 0.34.0 [C3] | 2026-11-02 | MIT OR Apache-2.0 [C3] | commits up to 2026-11-21, 339 open issues (including PRs) [G3] |
| `cargo-bundle` | 0.12.0 [C4] | 2026-09-20 | MIT OR Apache-2.0 [C4] | commits up to 2026-11-14, 78 open issues; README: "Very early alpha" [G4, B1] |
| NSIS direct | 3.13 [N1] | 2026-09-27 | zlib/libpng (compression modules: separate licenses) [N2] | maintained (regular releases) |
| Inno Setup direct | 7.1.1 and 6.7.4 [I1] | 2026-10-28 | "Inno Setup License", permissive, notices must be preserved [I2] | active repository |
| WiX Toolset direct | 7.0.1 [X1] | 2026-10-26 | MS-RL [X1]; **Open Source Maintenance Fee required if the project generates revenue** [X2] | active repository |
| `linuxdeploy` | 1-alpha-20251107-1 (tag), `continuous` 2026-11-01 [L1] | 2025-11-07 | MIT [L1] | last commit 2026-08-01 |
| `appimagetool` | 1.9.1 [L2] | 2025-11-18 | MIT [L2] | `continuous` 2026-11-06 |
| `create-dmg` | 1.3.0 [M1] | 2026-07-02 | MIT [M1] | active |

Excluded without detailed comparison: `cargo-deb`, `cargo-generate-rpm` (system packages, out of scope: spec excludes package managers), `cargo-appimage` 2.4.0 (GPL-3.0 [C5], AppImage only), AppImageKit (last release 2020 [L3]).

## Comparison table (exact versions)
`cargo-packager` 0.11.8 [P*], `cargo-wix` 0.3.9 [W*], `cargo-dist` 0.34.0 [D*], `cargo-bundle` 0.12.0 [B*].

| Criterion | cargo-packager 0.11.8 | cargo-wix 0.3.9 | cargo-dist 0.34.0 | cargo-bundle 0.12.0 |
|---|---|---|---|---|
| Windows: formats | NSIS (`.exe`) and MSI via WiX 3.11 [P1] | MSI only, Windows only [W1] | MSI (WiX v3), zip. No NSIS [D1, D2] | "experimental" MSI (`msi`, `wxsmsi`) [B1] |
| Linux: formats | AppImage, deb, pacman [P1] | none | tar.xz of standalone executable [D3] | AppImage, deb, rpm [B1] |
| macOS: formats | dmg and `.app`. **No zip** [P1] | none | archive of standalone executable, no `.app` and no dmg ("future installers", issue 24) [D1] | `.app`; dmg mentioned in README (`dmg_background` option) but missing from `--format` values: NF for a standalone dmg format [B1] |
| macOS x64 and arm64 | one invocation per `target_triple` (config field) [P2]; D: CI with one runner per arch | none | `x86_64-apple-darwin` and `aarch64-apple-darwin` targets in CI [D4] | multiple `--target`: universal binary via `lipo` [B1] (deviation: original ships two separate packages) |
| Per-user install, no admin | **Yes**, `install_mode` defaults to `CurrentUser`: `RequestExecutionLevel user`, directory `$LOCALAPPDATA\<product>`, keys in `HKCU` [P2, P3]. MSI: hardcoded `InstallScope="perMachine"` [P5] | Default template `perMachine` [W2]. Per-user: D (customizable template), NF | Default MSI in `%ProgramFiles%` [D2]. Per-user: NF | NF |
| Directory selection | Yes: `MUI_PAGE_DIRECTORY` page, skipped only in passive mode [P3]. MSI: `WixUI_InstallDir` [P5] | NF (template: `WixUI_FeatureTree` [W2]; D: customization page, unconfirmed) | Yes: MSI "choose where to install" menu [D2] | NF |
| Data preserved on uninstall | Yes by default: the `appdata_paths` option (empty by default) adds a checkbox, unchecked by default, that deletes those paths [P2, P3]. Without `appdata_paths`, nothing is deleted [P3] | D: an MSI only removes its own files | D: same as MSI | NF |
| Start Menu shortcut | Yes: `MUI_PAGE_STARTMENU` page and `CreateShortcut "$SMPROGRAMS\…"` ; in silent mode, created unless `/NS` is passed [P3]. Optional desktop shortcut on final page [P3] | Absent from default template (no `Shortcut` tag) [W2] | NF | NF |
| Uninstall entry | Yes: `Software\Microsoft\Windows\CurrentVersion\Uninstall\<product>` key with `DisplayName`, `DisplayIcon`, `DisplayVersion`, `UninstallString`, in `HKCU` in user mode [P3] | Yes (MSI: Add/Remove Programs, `ARPPRODUCTICON`) [W2] | Yes, explicitly stated in docs [D2] | NF |
| Icons: expected formats | NSIS: `installer_icon` (path, format unspecified: NF) [P2, P4]. MSI: an `.ico` looked up in `icons` [P5]. macOS: an `.icns` copied as-is, otherwise built from PNGs of valid ICNS sizes [P6]. Linux: PNG from `icons` [P7]. **`.ico` must be created**: repo only has `icon-512.png` | `.ico` for `ARPPRODUCTICON` (`product-icon`) [W2]. **`.ico` must be created** | NF | "SVG (Linux), ICNS, ICO, PNG, any format readable by the `image` crate", automatic conversion [B1] |
| Signing | Windows: `sign_command`, `certificate_thumbprint`, `tsp`, `digest_algorithm` [P2]. macOS: `signing_identity` (Developer ID) and notarization via env vars [P2]. **No ad-hoc**: signing only runs if `signing_identity` is set [P8]. D: `signing_identity = "-"` might yield ad-hoc signing via `codesign`, untested | `cargo wix sign` via Windows 10 SDK `signtool` [W1]. Nothing for macOS | Windows: SSL.com eSigner or Azure Artifact Signing, **x86_64 only** [D5]. macOS: NF | Apple: p12 and `apple-codesign` library, no notarization [B1]. Windows: Authenticode via bundled `osslsigncode`, **GPL-3.0-or-later**, behind `windows-signing` feature [B1]. Ad-hoc: NF |
| Without certificate | Produces unsigned output (D: no field required) | same (D) | same (D) | `windows-signing` errors if configured without the feature [B1]; unconfigured: D, unsigned |
| GitHub Actions | No generated workflow. **No prebuilt binary**: the 0.11.8 release page has no files [G5] and `taiki-e/install-action` has no `cargo-packager` manifest (404 on `main`) [G6]. So `cargo install --locked cargo-packager` in CI (compiled from source, D: several minutes), or third-party action pinned by SHA. D: does not call the GitHub API, so compatible with `contents: write` limited to the publish job | No workflow. No `taiki-e` manifest [G6]. WiX 3 preinstalled on GitHub runners (stated in cargo-dist docs [D2]) | **Generates** `.github/workflows/release.yml` (plan, build, host, publish, announce) [D6]. SHA pinning supported: `github-action-commits` [D7]. **Spec deviation**: final release is "non-draft" at the announce step [D6]; with `create-release = false`, it assumes an existing draft and **publishes it at the end** [D8]. Prebuilt binaries available [G7]. Generated workflow permissions: not reviewed (NF) | No workflow. No `taiki-e` manifest [G6] |
| Downloads during packaging | NSIS 3.09 and plugins from `github.com/tauri-apps/binary-releases`, verified with **SHA-1** [P4]. AppImage: `AppRun` and `linuxdeploy` from the same repo, and `linuxdeploy-plugin-appimage` from the moving `continuous` tag; no hash verification seen (D) [P7]. dmg: `create-dmg` script at a pinned commit [P9]. WiX 3.11.2, verified with SHA-256 [P5]. All from `github.com` / `raw.githubusercontent.com` | WiX: manual pre-installation [W1] | `dist` binary fetched by generated workflow (detail NF) | AppImage "continuous" runtime downloaded and cached [B1] |
| Compatibility with app-side minisign | Imposes nothing on the app: `cargo-packager-updater` 0.2.3 is a separate crate that simply isn't used [P10]. Optional minisign artifact signing (`--private-key`) [P11]: can be ignored and signed separately with `minisign`. Silent install flags: `/S` (NSIS), `/P`, `/R`, `/NS` [P3] | No updater (NF) | `install-updater` (axoupdater): shell and PowerShell installers only, experimental, out of scope [D9]. Shell/PowerShell installers fetch from GitHub (D) | No updater (NF) |
| Telemetry | No telemetry crate in `crates/packager/Cargo.toml`; network: `ureq` for tool downloads [P10]. Partial code inspection: D | NF | NF in config and CLI | NF |
| Artifact naming | `<name>_<version>_<arch>-setup.exe`, `<name>_<version>_<arch>.AppImage` [P4, P7]: differs from `${name}-${version}-${os}-${arch}.${ext}`; rename in workflow | `target/wix/` (NF on name) | `<name>-<target>.zip` or `.tar.xz` (D) | NF |
| Pre-release version (`1.0.0-rc.1`) | NSIS: D, full version used verbatim and `.0` appended for `VIProductVersion` (`add_build_number_if_needed` function) [P4]. MSI: `convert_version` requires numeric [P5]. Needs testing | WiX: numeric required (D) | Supports pre-releases (`publish-prereleases`) [D10] | NF |
| Required system dependencies | NSIS downloaded: none on Windows. Linux: `linuxdeploy` runs under FUSE or extracted (D) | WiX 3 + SDK for signing [W1] | WiX 3 for MSI [D2] | Shared libraries **not** bundled into the AppImage [B1]: Riff links `alsa`, `dbus`, `wayland`, `xkbcommon` (CI.yml, installed packages): fragile AppImage |

Direct tools (one row per tool, same criteria where the docs read cover them):

| Tool | What it provides | Verified | NF or deduced |
|---|---|---|---|
| NSIS 3.13 | Same engine as `electron-builder` in the original. Full control over `.nsi` script (per-user, directory, data, shortcuts). cargo-packager's `installer.nsi` template [P3] can serve as a base (Apache-2.0 OR MIT) | Version, date, license [N1, N2] | No NSIS docs read beyond license and download pages. Full script would have to be written and maintained. Signing: D, `signtool` as a separate step |
| Inno Setup 7.1.1 | `PrivilegesRequired=lowest`: never elevates, values `admin` or `lowest`, default `admin` [I3]. `DisableDirPage`: values `auto`, `yes`, `no` [I4]. `SetupIconFile` for icon [I5] | Cited directives | Visual mismatch with original (NSIS). Windows only. Data preservation and shortcuts: D, NF read |
| WiX 7.0.1 | Full MSI | MS-RL license and maintenance fee if revenue [X1, X2] | Per-user, directory, shortcuts: unread. Fee excluded as a dependency principle. MSI heavier than NSIS for this need |
| `linuxdeploy` + `appimagetool` | Library bundling (cargo-bundle README: the tool "wraps linuxdeploy / appimagetool" bundles [B1]); these are the building blocks cargo-packager invokes for AppImage [P7] | Versions, MIT licenses [L1, L2] | `linuxdeploy`: last tag in November 2025, rest in `continuous` (moving). Docs of these tools unread |
| Manual macOS | `ditto -c -k --keepParent` for zip, `codesign --sign -` for ad-hoc, `create-dmg` 1.3.0 or `hdiutil` for dmg | `create-dmg`: MIT, 2026-07-02 [M1] | `ditto` and `codesign` commands: D (general knowledge, Apple manpages unread). Require a macOS runner, hence CI |

## Differences from the original, by tool
| Original item | cargo-packager | cargo-wix | cargo-dist | cargo-bundle |
|---|---|---|---|---|
| NSIS x64, per-user, selectable directory, data kept | Compliant (V: NSIS template) | Deviation: MSI, `perMachine` | Deviation: MSI, Program Files | Deviation: experimental MSI |
| AppImage x64, `AudioVideo` category | Format present; category: `category` config field [P2], `AudioVideo` value: D | None | None | Format present, no library bundling |
| macOS dmg x64 and arm64 | dmg present, 2 runs (D) | None | No dmg | dmg: D, ambiguous |
| macOS zip x64 and arm64 | **Missing**: manual `ditto` | None | zip of bare executable, not a `.app` | Missing |
| macOS ad-hoc signing | Manual step (`codesign --sign -`), or `signing_identity` to test | None | None | NF |
| `${name}-${version}-${os}-${arch}.${ext}` | Renamed in workflow | same | Tool-specific naming | same |
| Updates (electron-updater) | Replaced by app's on-demand updater, tool-independent | same | same, `axoupdater` unused | same |
| Draft-only release | Compliant (tool publishes nothing) | Compliant | **Non-compliant by default** (publishes at end) | Compliant |

## Recommendation
**`cargo-packager` 0.11.8**: it is the only tool reviewed that produces both per-user NSIS (selectable directory, Start Menu shortcut, uninstall entry, preserved data, all verified in its `installer.nsi` template), AppImage, and dmg, without generating a workflow or publishing anything: the release workflow stays handwritten with SHA-pinned actions and `contents: write` limited to the publish job. It imposes neither an updater nor telemetry (D, see corresponding rows). `cargo-dist` is ruled out: no NSIS, AppImage, or dmg, and its final release publication contradicts the draft rule. `cargo-wix` and `cargo-bundle` are ruled out: MSI-only, or "early alpha" tool without AppImage library bundling.

Risks of `cargo-packager`, not to be hidden:
1. Last published release was 12 months ago (2025-11-27), while the repository still receives commits (2026-11-19). Recent commits are not in 0.11.8.
2. Uncontrolled downloads during packaging: NSIS 3.09 (3.13 has existed since 2026-09-27), plugins verified with SHA-1 only, `linuxdeploy-plugin-appimage` on moving `continuous` for AppImage. Supply-chain risk to document in `docs/RELEASING.md` and verify via a CI build before the first release.
3. No prebuilt binary: `cargo install --locked` in CI (build time, and a new build dependency to note). Alternative: pin a download by SHA-256.
4. No macOS zip or ad-hoc signing: two manual commands to write in the workflow, untested here.
5. `.ico` and `.icns` must be generated from `icon-512.png` (512 px: D, no 1024 px variant for Retina `.icns`). The `.exe` icon itself requires a `build.rs`, outside the tool.
6. Linux and macOS cannot be built on the development machine: CI validation only. AppImage depends on how `linuxdeploy` handles `libasound`, `libdbus`, `libwayland`, `libxkbcommon`: D, untested.
7. Product name: the NSIS template derives the uninstall key and default folder from `PRODUCTNAME` (V): the final name must differ from "Riff" for coexistence (linked to decision 5 of the spec).
8. Pre-release versions (`1.0.0-rc.1`): NSIS and WiX behavior needs testing, D.

Fallback if `cargo-packager` is rejected: direct NSIS 3.13 (`.nsi` script modeled on [P3]), `linuxdeploy` and `appimagetool` for AppImage, `ditto`, `codesign`, and `create-dmg` on macOS. More control, more maintenance, same CI constraints.

## Sources
Recorded on 2026-11-22. Files are read at the exact version tag.

Crates.io (public API `crates.io/api/v1/crates/<name>`):
- [C1] https://crates.io/crates/cargo-packager/0.11.8
- [C2] https://crates.io/crates/cargo-wix/0.3.9
- [C3] https://crates.io/crates/cargo-dist/0.34.0
- [C4] https://crates.io/crates/cargo-bundle/0.12.0
- [C5] https://crates.io/crates/cargo-appimage/2.4.0

cargo-packager, tag `cargo-packager-v0.11.8` (base: https://github.com/crabnebula-dev/cargo-packager/blob/cargo-packager-v0.11.8):
- [P1] `/crates/utils/src/lib.rs` (`PackageFormat` enum) and `/README.md`
- [P2] `/crates/packager/src/config/mod.rs` (`NsisConfig`, `NSISInstallerMode`, `MacOsConfig`, `WindowsConfig`, `icons`, `target_triple`, `category`)
- [P3] `/crates/packager/src/package/nsis/installer.nsi`
- [P4] `/crates/packager/src/package/nsis/mod.rs`
- [P5] `/crates/packager/src/package/wix/main.wxs` and `/mod.rs`
- [P6] `/crates/packager/src/util.rs` (`create_icns_file`) and `/package/app/mod.rs`
- [P7] `/crates/packager/src/package/appimage/mod.rs`
- [P8] `/crates/packager/src/package/app/mod.rs` (signing gated on `signing_identity`)
- [P9] `/crates/packager/src/package/dmg/mod.rs`
- [P10] `/crates/packager/Cargo.toml`, `/crates/updater/Cargo.toml`
- [P11] `/crates/packager/src/cli/mod.rs`
- [G1] https://github.com/crabnebula-dev/cargo-packager (GitHub API: latest commit, issues)
- [G5] https://github.com/crabnebula-dev/cargo-packager/releases/tag/cargo-packager-v0.11.8 (asset list: empty)

cargo-wix, tag `0.3.9` (base: https://github.com/volks73/cargo-wix/blob/0.3.9):
- [W1] `/README.md`
- [W2] `/src/templates/main.wxs.mustache`
- [G2] https://github.com/volks73/cargo-wix (GitHub API). The page https://volks73.github.io/cargo-wix/ could not be read ("Not Found").

cargo-dist, tag `v0.34.0` (base: https://github.com/axodotdev/cargo-dist/blob/v0.34.0/book/src):
- [D1] `/installers/index.md`
- [D2] `/installers/msi.md`
- [D3] `/artifacts/archives.md`
- [D4] `/reference/config.md` (`targets`)
- [D5] `/supplychain-security/signing/windows.md`
- [D6] `/ci/index.md`
- [D7] `/reference/config.md` (`github-action-commits`)
- [D8] `/ci/customizing.md` (`create-release = false`)
- [D9] `/installers/updater.md`
- [D10] `/reference/config.md` (`publish-prereleases`)
- [G3] https://github.com/axodotdev/cargo-dist ; [G7] https://github.com/axodotdev/cargo-dist/releases/tag/v0.34.0

cargo-bundle, tag `v0.12.0`:
- [B1] https://github.com/burtonageo/cargo-bundle/blob/v0.12.0/Readme.md (`master` README returns 404: read at tag)
- [G4] https://github.com/burtonageo/cargo-bundle

Direct tools:
- [N1] https://nsis.sourceforge.io/Download ; [N2] https://nsis.sourceforge.io/License
- [I1] https://github.com/jrsoftware/issrc/releases ; [I2] https://github.com/jrsoftware/issrc/blob/is-7_1_1/license.txt ; [I3] https://jrsoftware.org/ishelp/topic_setup_privilegesrequired.htm ; [I4] https://jrsoftware.org/ishelp/topic_setup_disabledirpage.htm ; [I5] https://jrsoftware.org/ishelp/topic_setup_setupiconfile.htm
- [X1] https://github.com/wixtoolset/wix/blob/v7.0.1/LICENSE.TXT ; [X2] https://github.com/wixtoolset/wix/blob/v7.0.1/README.md ("Open Source Maintenance Fee" section)
- [L1] https://github.com/linuxdeploy/linuxdeploy/releases ; [L2] https://github.com/AppImage/appimagetool/releases ; [L3] https://github.com/AppImage/AppImageKit/releases
- [M1] https://github.com/create-dmg/create-dmg/releases
- [G6] https://github.com/taiki-e/install-action/tree/main/manifests (no manifest for `cargo-packager`, `cargo-wix`, `cargo-dist`, `cargo-bundle`)

Unread pages: docs.rs documentation (the tag's source code was read instead), cargo-wix HTML documentation, cargo-dist shell and PowerShell pages, `release.yml` workflow generated by cargo-dist (never generated), NSIS docs beyond license and download, WiX 7, `linuxdeploy`, `appimagetool`, and `create-dmg` docs, Apple pages on `codesign` and `ditto`.
