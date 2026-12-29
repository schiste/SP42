# ADR-0035 · Validate runtime inputs at the edge

**Status:** Proposed for maintainer review
**Date:** 2026-12-29
**Author:** Codex
**Summary:** Parse operator settings at startup and validate incoming records before they affect state, while preserving wire formats and excluding sensitive data from diagnostics.

## Context

SP42 runs in a browser, a native webview, a server and several command-line
programs. A syntactically valid response can still be unusable. For example,
an empty search result is meaningful evidence, while an invalid search
response says nothing about whether a particular claim is supported.

The server also used to read some deployment settings per request. A partial
inference configuration was first detected when someone submitted work.
Errors from provider responses could reach logs, browser history and status
reports.

## Decision

- Parse configuration at startup in each native application. The server
  validates its deployment mode, public endpoints and worker settings before
  binding. An absent inference endpoint and model list disable verification.
  Configuring only one fails startup. Both citation routes borrow the same
  configured clients. Keep the existing session and CSRF checks ahead of any
  use of these clients.
- Expose only public settings in web builds. Use a synthetic private value in
  CI to test the packaged output. Log operation and status information and
  keep credentials and upstream response text out of diagnostics.
- Decode known response shapes into narrow private types. A positive
  revision ID returned by MediaWiki has a different constraint from an
  incoming verify request, where zero explicitly means latest. Keep the
  existing public representations. Reject malformed data before mutations
  or changes to local state.
- Keep explicit property checks where a provider legitimately returns
  several shapes. Preserve the distinction between an unavailable lookup and
  a successful search with no matches.

## Alternatives

Changing the public DTOs would impose a client migration. Repeating checks
in every consumer would allow the same input to be interpreted differently.
Private adapters let the applications keep existing wire contracts while
testing input semantics in isolation.

## Consequences

Operators restart the process after changing environment settings. Invalid
responses can produce an explicit error where a previous version displayed
an empty result. The public route set, serialized field names and storage
layout are unchanged. Static checks catch specific unsafe conversions.
Fixtures exercise malformed records, normal responses and legacy variants.
