---
title: "A plugin's own UI runs as an app bound to one plugin node, with a file sandbox that is skipped on kernels without Landlock"
author: Jacob
date: 2026-12-28
branch: opus-397-device-ui-host
cost: { minutes: 27, tokens: 255429 }
id: l-74455868
scope: repo
status: active
src: agent
touches:
  - ui/src/apps/host.rs
  - core/control/rust/src/rpc.rs
---

## Decided
- A plugin UI module is not a new kind of process host: it is a Manifest with `node` set, run by the existing apps' host, so crash, hang, memory, process-count, orphan and log handling are the apps' own. Its app ID is `plugin-ui.<node>`.
- The engine binds the connection to the node (`apps.connect`'s `node`, from the trusted host only). A bound connection may call only the parameter and UI-channel methods, and only for that node. It may not subscribe or ask for further connections, so a UI polls instead of subscribing.
- Sandbox: Landlock leaves every file readable and only /dev/shm and /dev/null writable. The ruleset is made in the parent and only entered between fork and exec. On a kernel without Landlock the module starts anyway, as apps do, with a line on stderr.
- CPU: nice 10 always; in a cgroup, cpu.max half a core and cpu.weight 50. CPU is throttled, never a reason to kill. Memory over the declared budget kills, as for apps.
- No data folder, and no app-memory.json measurement: node numbers are reused by other plugins.

## Watch out
- The apps' host stops an app whose package's app.json is gone. A plugin package has none, so a plugin UI watches its program file instead (`marker`). Without that, it is killed within 100 ms.
- In host tests, `gone(pid)` reaps the child (the test process is its parent). Any check that needs the host's own wait, such as memory.closed, must come before it.
- The shell's view toggle that calls this lives in #393's shell side (batch-1228a when written). Until then the API is test-only, behind cfg_attr allow(dead_code), because the `apps` module is private and CI clippy uses -D warnings.
- The Landlock test runs only on Linux: use Docker oscairn-ci-rust:24.04, with the CI apt packages for the UI installed first.

In the code: ui/src/apps/plugin_ui.rs (manifest, sandbox), ui/src/apps/host.rs (Proc.marker/plugin_ui/closed, close, cgroup's plugin_ui), core/control/rust/src/rpc.rs (NODE_METHODS, scoped), local_socket.rs relay_connect.
