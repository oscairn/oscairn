---
title: "A package may carry another package's item type, but never replaces the one installed here; a repository holds each package to its own types"
author: Jacob
date: 2026-12-27
branch: opus-967-security
cost: { minutes: 1, tokens: 1839 }
id: l-6eb92c0c
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/packages_install.rs
  - tools/package-repository/template/scripts/build-index.py
  - core/control/rust/tests/packages_install.rs
  - core/control/rust/tests/item_types.rs
---

## Decided
An exported item's package (its ID is the item's) carries the item's type as `Types/<owner package ID>/...`, so a device without that type can open the item. Such a carried type is installed only where no type of that ID is installed. It never replaces the one its owner installed; the items then use the installed one. A package replaces a type only under its own ID, and a package installed from a repository is held to its signer (#854), so the owner's update path stays.
The repository index builder is stricter: every declared type must be under the releasing package's own ID, since nothing published there is an export.

## Tried and ruled out
Refusing every type whose owner is not the package's ID (the deep review's first suggestion for #967). It broke the item type tests at once: exporting a pattern and installing the export on a second device failed, because the export's package ID is the item ID.

## Watch out
A carried type that is not installed yet is installed under its owner's ID, so a package can plant a type before its owner arrives. The owner's own install then replaces it, as owner equals package ID.

In the code: core/control/rust/src/session/packages_install.rs `validate_library_part`; tools/package-repository/template/scripts/build-index.py `typed4`; tests core/control/rust/tests/packages_install.rs `a_package_never_replaces_another_packages_item_type`, core/control/rust/tests/item_types.rs (export round trip).
