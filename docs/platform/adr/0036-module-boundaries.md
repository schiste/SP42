# ADR-0036: Module dependencies inside SP42 crates

**Status:** Proposed for maintainer review
**Date:** 2026-12-29
**Author:** Codex
**Summary:** Keep stored records independent of handlers, hide concrete clients behind read interfaces, and keep wire request construction outside view closures.

## Context

[ADR-0013](0013-layered-platform-domain-architecture.md) orders workspace
crates. Rust also permits two files in a crate to depend on each other.
For example, the server state used record types owned by the handlers
that consume the state. This made a change to the shape of one cache
depend on the implementation of the corresponding HTTP route.

## Decision

- In `sp42-server`, the state module owns stored records, shared synchronization handles
  and snapshot lookup. Request handlers own authorization and ordering.
  Pure formatters and shared data types live below their consumers.
- The server uses separate interfaces for public citation metadata and
  authenticated wiki reads. A Citoid lookup accepts a source URL. It has
  no credential argument. The wiki query adapter owns bearer headers and
  retry policy. Callers still decide how to handle a failed lookup.
- In `sp42-app`, the browser live adapter owns patrol query serialization. Citation
  request builders bind the operator's selection to the reviewed revision.
  The repair preview and the submission use the same prepared value.
- Existing public paths forward to moved definitions. Keep all field
  names, serialization attributes, defaults and HTTP representations.

## Enforcement and limits

`scripts/check-layering.sh` checks the workspace graph and rejects direct
dependencies on concrete transports and database clients in domain crates.
`scripts/check-architecture.py` checks explicit file imports and selected
transport and view patterns. It follows conventional module paths and
grouped imports, excluding entry composition and test modules. Generated
references, aliases through re-exports and conditional compilation still
need review. The compiler checks the actual build targets.

## Alternatives

Adding a workspace crate for each shared record would expand the public
API and complicate the browser dependency graph. Private modules allow
the current consumers to share a type without adding a package.
