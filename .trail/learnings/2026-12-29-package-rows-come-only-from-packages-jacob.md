---
title: Package rows come only from packages.installed; merging library.libraries listed package parts as packages that could not be removed
author: Jacob
date: 2026-12-29
branch: opus-991-package-manager
cost: { minutes: 65, tokens: 713100 }
id: l-592e4852
scope: repo
status: active
src: agent
touches:
  - ui/src/library/removal.rs
  - ui/src/library/catalog_flow.rs
  - ui/src/shell/library_glue.rs
---

## Decided
The Package Manager (#991) lists installed packages only from `packages.installed`. The control layer already nests a package's parts (RFC 0050, such as its `.init` library) under the package, so the UI shows them in the panel's Included parts and never as rows. Uninstall always sends the package's own ID; the engine removes the parts with it.

## Tried and ruled out
The old Settings Installed page also merged `library.libraries` and added a row for any library whose ID matched no `kind == "library"` package. A part such as `org.oscairn.classical-organ.init` then showed as a package of its own, and removing it failed with "no package ... is installed". Do not merge the libraries list back into package rows.

## Watch out
- The Library test fakes answer requests in the same `settle`, so a "Checking what uses it..." notice is replaced before a test can see it. To test a cancel at that stage, call `r.c.tool(at)` without settling.
- Hops between the Library and Settings from the generic `on_library`/`on_settings` closures must go through non-generic methods (`open_manager`, `open_repositories`). A closure that calls the other generic directly hits rustc's recursion limit.
- The bar's package actions follow the row the cursor was last on (`Catalog::chosen`). Without that, moving the dial up to the bar loses Install and Parts....

In the code: ui/src/library/catalog_flow.rs `installed_map`, `Catalog::in_view`, `keep_chosen`; ui/src/library/removal.rs; ui/src/shell/library_glue.rs `open_manager`.
