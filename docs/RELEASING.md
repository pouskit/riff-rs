# Publishing Corrode music on GitHub

## Push the fork

On GitHub, fork [pouskit/riff-rs](https://github.com/pouskit/riff-rs) into your account. From your local checkout, replace `YOUR-USER` and `YOUR-FORK` with that fork’s owner and repository name.

```sh
git switch dev
git remote add origin https://github.com/YOUR-USER/YOUR-FORK.git
git remote -v
git push -u origin dev
```

Use `git remote set-url origin ...` if `origin` already exists. The existing `upstream` remote points to Riff. Set `dev` as your fork’s default branch on GitHub if you want the Corrode README and source to appear on its landing page.

## Publish a portable Windows preview manually

1. Build the Windows executable with `cargo build --release --locked -p riff-app --bin corrode-music`.
2. On your fork, open **Releases → Draft a new release**.
3. Use a unique tag such as `portable-preview-1` and target the branch or commit you built. The package workflow only fires for tags starting with `v`.
4. Attach `target/release/corrode-music.exe` under **Assets**. Add release notes and the SHA-256 from PowerShell's `Get-FileHash .\target\release\corrode-music.exe -Algorithm SHA256`.
5. Mark it as a pre-release and publish when ready. Users download this portable build manually.

## Build installers with GitHub Actions

1. Enable Actions on your fork and ensure its settings allow the `Release` workflow to run. The workflow builds for Windows, Linux, and macOS and creates a draft on your fork.
2. Choose a new version, for example `1.1.0`. The current checkout inherited Riff’s `v1.0.0` tag. Keep that tag where it is.
3. Edit `[workspace.package].version` in `Cargo.toml`, refresh `Cargo.lock` with `cargo check --release -p riff-app`, and update `CHANGELOG.md`. If you want Windows in-app installation, embed your own update public key **before** tagging, as described below.
4. Commit the version changes on `dev`, then push that branch and the one new tag.

```sh
git push origin dev
git tag -a v1.1.0 -m "Corrode music 1.1.0"
git push origin v1.1.0
```

5. Open **Actions → Release** to follow the build. When it finishes, open the draft in **Releases**, edit its notes, and review the assets. Attach the minisign signature before publishing if you want the installer to work with Windows in-app updates. A manual download is available from the release page once you publish.

See [GitHub’s release instructions](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository).

## Signing Windows updates

The Windows app’s **Download and install** button requires a matching minisign signature and SHA-256. GitHub Actions packages installers and generates checksums. The maintainer signs the installer locally.

## What the application verifies

For version `X.Y.Z` (tag `vX.Y.Z`), the application downloads from `https://github.com/<REPOSITORY>/releases/download/vX.Y.Z/`. The release workflow sets `CORRODE_RELEASE_REPOSITORY` to the publishing repository at build time. Local builds require that variable to check for releases.

| File | Role |
|---|---|
| `corrode-music_X.Y.Z_x64-setup.exe` | NSIS installer built by `cargo packager --release --formats nsis` |
| `corrode-music_X.Y.Z_x64-setup.exe.minisig` | minisign signature of the installer |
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

This checkout contains the inherited upstream public key. For Corrode releases, embed a public key whose matching secret key you control and check that the installer verifies with that public key before publishing. Users of an older build containing the upstream key will need to download the first Corrode installer manually. An already-installed version accepts updates signed with the key embedded in that version.

## 5. Sign the draft installer

The `.github/workflows/release.yml` workflow (pushed tag `vX.Y.Z`, matching `v` + `[workspace.package].version`) builds the packages in CI and creates a draft release with the installers and `SHA256SUMS`. It does not sign anything. From an empty directory, download the Windows installer and checksums from the draft:

```
gh release download vX.Y.Z --repo YOUR-USER/YOUR-FORK --pattern "corrode-music_X.Y.Z_x64-setup.exe" --pattern SHA256SUMS
```

Check the installer's SHA-256 against `SHA256SUMS` (Git Bash, Linux, or macOS; PowerShell: `Get-FileHash -Algorithm SHA256`, compared to the installer's line):

```
sha256sum --ignore-missing -c SHA256SUMS
```

Sign:

```
minisign -Sm corrode-music_X.Y.Z_x64-setup.exe
```

Command from the project documentation: the signature is written to `corrode-music_X.Y.Z_x64-setup.exe.minisig` (default `<file>.minisig`, `-x` option to override). The default trusted comment is `timestamp:<epoch>` followed by `file:<filename>` (source: `src/minisign.c` in version 0.12).

Pre-publication check:

```
minisign -Vm corrode-music_X.Y.Z_x64-setup.exe -P <base64 public key>
```

`SHA256SUMS` lists all delivered files; only the Windows installer line is read by the application.

## 6. Attach to the release (draft)

Upload the signature to the draft (the installer and `SHA256SUMS` are already attached):

```
gh release upload vX.Y.Z corrode-music_X.Y.Z_x64-setup.exe.minisig --repo YOUR-USER/YOUR-FORK
```

The tag must be `vX.Y.Z` (with `v`). Double-check the names of all three files, and only then publish the draft: the workflow never publishes automatically.

Linux (AppImage) and macOS (dmg): no automatic installation; the "Open release page" button opens the release page.

## 7. Key rotation

1. Generate a new key pair (`minisign -G -p new.pub -s new.key`, `-p` and `-s` options from the documentation).
2. Transition release: embed the new public key, sign it with the OLD key (existing installations only know the old key), and publish.
3. Subsequent releases: sign with the new key only.
4. Compromised key: the current mechanism accepts only a single embedded key. Existing installations then cannot auto-update to a version signed with a new key: publish a notice on the release page and have users download the installer manually (README: SHA-256 verification). Destroy the old secret key.

## What has not been tested

The fork’s GitHub packaging run and in-app installer flow still need an end-to-end release test.
