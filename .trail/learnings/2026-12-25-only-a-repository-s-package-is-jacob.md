---
title: "Only a repository's package is held to its signer; a package installed from a file is not, because exports share one ID across signers (#854)"
author: Jacob
date: 2026-12-25
branch: fable-854-pkg-id-guard
cost: { minutes: 43, tokens: 184218 }
id: l-22f2666d
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/packages_install.rs
  - core/control/rust/tests/packages_install.rs
  - docs/control-protocol.md
  - docs/rfcs/0050-packages-with-multiple-part-types.md
  - core/control/rust/tests/archives.rs
---

## Decided
A package whose ID is installed here from a repository is replaced only by a package from the same signer key. Another key's package, or an unsigned one, is refused until the installed one is removed, from a file or a repository, and choosing to replace does not change it. The same signer's file keeps the record under its repository, so the rule still holds after a by-hand update.

## Tried and ruled out
Holding every record to its signer, with replace confirming unsigned to signed. A signed and an unsigned export of the same Performance have the same package ID, so this refused ordinary sharing between users. A repository's package is always signed, so replace had nothing left to confirm and was dropped from the rule.

## Watch out
A publisher's signed package installed by hand from a file is not protected against another file of its ID. Closing that needs a way to tell an export from a published package; asked of the owner on the issue.
The archive tests skip themselves and pass without the fixture plugin, which hid the export break: the first full run was green.
The download test that counts 4 blobs at once failed 3 times in this work under a load average over 40 and passed otherwise; not shown to be unrelated.

In the code:
- core/control/rust/src/session/packages_install.rs: record_conflict, called at the top of install_staged_parts; record_parts keeps the repository for the same signer.
- core/control/rust/tests/packages_install.rs: a_strangers_file_does_not_take_over_a_repositorys_package, a_files_package_is_replaced_by_a_file_from_anyone.
- core/control/rust/tests/archives.rs: a_signed_export_and_who_is_trusted needs OSCAIRN_TEST_MEMORY set to kick-clap-fixture-normal.clap.
- docs/rfcs/0050-packages-with-multiple-part-types.md, Install rules per kind.
