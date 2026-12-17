# Release Belltower and OpenSci

Publish the CLI, Linux installer, Mac app and hosted client from the same reviewed source. Maintain a private release log with the commit, workflow runs, digests, notarization results and rollback targets. Keep credentials, customer data and deployment configuration outside the repository.

## Prepare a candidate

1. Update the workspace version in `Cargo.toml`, resolve `Cargo.lock` and run `make openapi`. Check that only intended packages and API fields changed. Leave public download links on the last verified release until the replacements exist.
2. Run focused tests and [the relevant journeys](journeys.md). Check sign-in, host access, offline trace review, reconnects and new or changed permissions. Record live and simulated results separately.
3. Get independent review. Verify the merged commit on `main` with [CI](../../.github/workflows/ci.yml) and [Team installation](../../.github/workflows/team-installation.yml). For an unpublished rehearsal, use `gh workflow run release.yml --ref BRANCH` without a release tag. Use `gh workflow run desktop.yml --ref BRANCH` for a development app.

## Publish the binaries

- Push an annotated `vX.Y.Z` tag at the verified commit. [Release](../../.github/workflows/release.yml) checks the version and the main-branch runs for that SHA. Inspect the five CLI targets, both Linux runtime archives, checksums and version-pinned installer. Compare the installer against the tagged source with only its release tag filled in.
- The [desktop workflow](../../.github/workflows/desktop.yml) builds both architectures from the matching runtimes. Verify the preview checksums. An ad hoc preview is for testing. Use a trusted Mac to sign the bundled helpers (`belltower`, `bt-tui` and `bt-record`), desktop host, server and then the app with Developer ID, stable identifiers, hardened runtime and timestamps. Follow [desktop packaging](../../deploy/desktop/README.md).
- Reuse the existing notarization profile on the signing Mac. Check `xcrun notarytool history --keychain-profile Belltower` from the signed-in session. If the profile appears missing, retry there before requesting credentials. Check the submission name, time and ID before repeating an interrupted upload. A submission can already be visible to Apple while the local command is still running.
- Submit each signed app archive to Apple, require acceptance, staple and validate the ticket, then repackage. Verify the extracted final archives with `codesign --verify --deep --strict` and `spctl --assess --type execute`. Upload the distinct notarized ZIPs and their SHA-256 files and recheck the downloaded bytes.

## Deploy the router and clients

1. Follow the [router guide](../../deploy/routed-host/README.md#run-a-router). Verify the browser artifact from **Team installation** against the same SHA and digest. Stage the router, dependencies, browser transport, workspace assets, website, pinned installer and signed downloads together. Rehearse sign-in and chat access with a disposable registry.
2. Preserve the previous deployment, configuration, host registry and separate vault key. Never replace a live registry with the rehearsal database. Verify staged digests before switching. Restart the router and check readiness, host reconnection, login, downloads and chat navigation. A browser may need a fresh sign-in after restart.
3. If verification fails, stop further upgrades and preserve the current data. Switch the router or download links back only after checking that the previous code still understands all written data. For a host, follow the [upgrade precautions](../install.md#upgrading-an-existing-installation). Once a journal changes format, prefer a forward fix. If rollback is necessary, keep the new journal, restore the matched pre-upgrade backup separately and reconcile later work before accepting writes. Recheck health.
4. Update the [README](../../README.md) and [download page](../../deploy/routed-host/download/index.html) to the verified version. Compare the live page and installer byte-for-byte with their intended contents. Run `gh workflow run public-linux-install.yml --ref main` and inspect the [public checks](../../.github/workflows/public-linux-install.yml).
5. Upgrade existing hosts only after checking for active work and preserving their previous installation. Verify the running service and the CLI version separately. Check an existing chat, a fresh chat, file access, login persistence and remote access. A Linux allocation on a new machine can require fresh ORCID approval even when the home directory persists.
