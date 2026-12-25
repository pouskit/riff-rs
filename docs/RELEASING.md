# Publishing a signed release

Application updates ("Download and install" button in "About", Windows only) reject any installer whose minisign signature or SHA-256 does not match. This document describes what the maintainer runs on their machine. CI workflows contain no keys and make no minisign signature.

## What the application verifies

For version `X.Y.Z` (tag `vX.Y.Z`), the application downloads from `https://github.com/<REPOSITORY>/releases/download/vX.Y.Z/` (`REPOSITORY`: `crates/riff-app/src/system/updates.rs`):

| File | Role |
|---|---|
| `riff-app_X.Y.Z_x64-setup.exe` | NSIS installer built by `cargo packager --release --formats nsis` |
| `riff-app_X.Y.Z_x64-setup.exe.minisig` | minisign signature of the installer |
| `SHA256SUMS` | checksums in `sha256sum` format: `<64 hex chars>  <filename>` |

Rejected (file deleted, nothing executed) if: embedded public key is missing, `.minisig` is missing or unreadable, signature is from another key, installer was modified, trusted comment lacks `file:<installer filename>`, entry is missing from `SHA256SUMS`, or SHA-256 differs.

The trusted comment is signed: it binds the signature to the filename (and thus the version), preventing an older signed installer from being passed off as a newer one. Do not use `-t` when signing, or set it to `file:<exact installer filename>`.

## 1. Install minisign

Verified version: 0.12 (released 2025-01-15), Windows, Linux, and macOS binaries at https://github.com/jedisct1/minisign/releases/tag/0.12 (project page: https://jedisct1.github.io/minisign/). Verify the downloaded binary's signature using the public key listed on the project page.

## 2. Generate the key pair (once, on the maintainer's machine)

```
minisign -G
```

Command from the project documentation: the public key is printed and written to `minisign.pub`; the secret key is encrypted with a passphrase and written to `~/.minisign/minisign.key`. Choose a strong passphrase (only use `-W` for a test key).

## 3. Guard the private key

- `~/.minisign/minisign.key` stays on the maintainer's machine, with an encrypted offline backup (removable media). Losing the key requires key rotation (section 7).
- Never commit it to the repository, never store it in a GitHub Actions secret, and never include it in a message or screenshot. `.gitignore` does not protect against a forced add: check `git status` before every commit.

## 4. Embed the public key

Open `minisign.pub`: the second line (base64, starting with `RW`) is the key. Copy it into the single constant `UPDATE_PUBLIC_KEY` in `crates/riff-app/src/system/update_install.rs`.

Production key embedded since 1.0.0 (key ID `4050AF6BFAC3CAB6`), verified by `the_production_key_decodes_and_refuses_test_signatures`. An empty constant causes all updates to be rejected. The key must be embedded in a published release before signing subsequent versions: an already-installed version only recognizes the key it contains.

## 5. Sign the draft installer

The `.github/workflows/release.yml` workflow (pushed tag `vX.Y.Z`, matching `v` + `[workspace.package].version`) builds the packages in CI and creates a draft release with the installers and `SHA256SUMS`. It holds no key and makes no minisign signature; GitHub signs a keyless provenance attestation of the installers and `SHA256SUMS`. From an empty directory, download the Windows installer and checksums from the draft:

```
gh release download vX.Y.Z --pattern "riff-app_X.Y.Z_x64-setup.exe" --pattern SHA256SUMS
```

The same run also uploads `symbols-windows-x64`: `riff_app.pdb` and the `riff-app.exe` it was built with, needed to read a crash address of this build. Download it now and keep it offline with the version, since it expires after 90 days:

```
gh run list --workflow release.yml
gh run download <run-id> -n symbols-windows-x64 -D symbols-X.Y.Z
```

Any GitHub account can download an artifact of a public repository: this one only holds names and line numbers of code that is already public.

Check the installer's SHA-256 against `SHA256SUMS` (Git Bash, Linux, or macOS; PowerShell: `Get-FileHash -Algorithm SHA256`, compared to the installer's line):

```
sha256sum --ignore-missing -c SHA256SUMS
```

Check its provenance attestation too, so that only a file built from this repository gets signed:

```
gh attestation verify riff-app_X.Y.Z_x64-setup.exe -R pouskit/riff-rs
```

Sign:

```
minisign -Sm riff-app_X.Y.Z_x64-setup.exe
```

Command from the project documentation: the signature is written to `riff-app_X.Y.Z_x64-setup.exe.minisig` (default `<file>.minisig`, `-x` option to override). The default trusted comment is `timestamp:<epoch>` followed by `file:<filename>` (source: `src/minisign.c` in version 0.12).

Pre-publication check:

```
minisign -Vm riff-app_X.Y.Z_x64-setup.exe -P <base64 public key>
```

`SHA256SUMS` lists all delivered files; only the Windows installer line is read by the application.

## 6. Attach to the release (draft)

Upload the signature to the draft (the installer and `SHA256SUMS` are already attached):

```
gh release upload vX.Y.Z riff-app_X.Y.Z_x64-setup.exe.minisig
```

The tag must be `vX.Y.Z` (with `v`). Double-check the names of all three files, and only then publish the draft: the workflow never publishes automatically.

Linux (AppImage) and macOS (dmg): no automatic installation; the "Open release page" button opens the release page.

Jam and playlist links (`riff://jam/…`, `riff://playlist/…`): the Windows installer registers the scheme, and Windows passes the link as an argument. macOS declares it too but delivers a link through an Apple event, which Riff does not read yet: there the link only opens Riff. The web pages of an invitation (`docs/jam/`) and of a shared playlist (`docs/playlist/`, which uses the style sheet of the former) are served by GitHub Pages from the `/docs` folder of `master`.

## 7. Key rotation

1. Generate a new key pair (`minisign -G -p new.pub -s new.key`, `-p` and `-s` options from the documentation).
2. Transition release: embed the new public key, sign it with the OLD key (existing installations only know the old key), and publish.
3. Subsequent releases: sign with the new key only.
4. Compromised key: the current mechanism accepts only a single embedded key. Existing installations then cannot auto-update to a version signed with a new key: publish a notice on the release page and have users download the installer manually (README: SHA-256 verification). Destroy the old secret key.

## What has not been tested

An actual in-app update installation (installer launched with `/S /P /NS /R`, app closed and relaunched) has never been executed: no production key, no public repository, no release yet. Validate with a dummy update from one version to another.
