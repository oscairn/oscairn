# Oscairn documentation

This is an early project: APIs marked `draft` can change, and a design proposal is not
an implemented capability. To build and run Oscairn, see the [project README](../README.md).

| Section | What is in it |
| --- | --- |
| [Developing](developing/index.md) | Building a plugin, controller, host or hardware integration: the [developer guide](developing/developer-guide.md), [plugins](developing/index.md#plugins), [host and control](developing/index.md#host-and-control), [file formats](developing/index.md#formats), the [architecture](developing/architecture.md) and the [roadmap](developing/roadmap.md) |
| [Devices](devices/index.md) | Each instrument Oscairn runs on, or converts sounds from: what works, what was tested and how to try it |
| [RFCs](rfcs/README.md) | The design decisions, one short document each: what was decided, why, and what is built |

When changing a public behavior, update its owning document, schema if applicable, and
an executable test in the same change. Keep implemented behavior here and proposals in
the RFCs; avoid instructions that depend on a chat transcript or an unmerged branch.
