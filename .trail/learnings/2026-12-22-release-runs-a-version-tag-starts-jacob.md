---
title: "Release runs: a version tag starts everything, and a device's upgrade is made only with a signing key"
author: Jacob
date: 2026-12-22
branch: opus-278-release-pipeline
cost: { minutes: 5, tokens: 189023 }
id: l-05994fde
scope: repo
status: active
src: agent
touches:
  - ".github/workflows/release.yml"
  - core/CMakeLists.txt
  - docs/releasing.md
  - tools/release-plan.py
  - tools/test_release_plan.py
---

## Decided
- A pushed version tag builds every target and fills the tag's draft release. A start by hand stays, for one target or a few. A person still publishes the draft.
- The upgrade build is the install bundle itself, signed as one update file, because the device's update method is to unpack a whole new system beside the running one. No second image is built.
- Without the signing key the job makes no upgrade file and says so. It does not fail, and it does not make an unsigned file: the format has none.
- The signing tool is built in a step before the one that has the key, so that no dependency's build script can read it.
## Tried and ruled out
- A separate unsigned manifest beside the bundle as the upgrade build: the owner had already decided one signed archive.
- The list of targets as shell inside the workflow: it could not be tested, and a target named twice made two jobs that upload the same artifact.
## Watch out
- The upgrade's two file names have no version and use the device profile's name, not the target's: the device's updater looks for exactly those at the release's address. Change both sides together.
- The repository also publishes other releases (sample types), so GitHub's "latest release" address may not be Oscairn's.
In the code: tools/release-plan.py, .github/workflows/release.yml (secret OSCAIRN_UPDATE_KEY, files oscairn-fantom-07.oupdate and .release), docs/releasing.md.
