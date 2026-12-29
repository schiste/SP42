# SP42 architecture map

<!-- GENERATED FILE — do not edit by hand. -->
<!-- Regenerate with: scripts/generate-architecture-map.sh -->
<!-- Verify freshness with: scripts/generate-architecture-map.sh --check -->

The workspace crate graph, layered per
[ADR-0013](adr/0013-layered-platform-domain-architecture.md), annotated with
the ADRs that shaped each crate. Crates and dependency edges come from
`cargo metadata`; layers come from the map in `scripts/check-layering.sh`;
an ADR or PRD is linked to a crate when the document names that crate.

The dependency invariant (`platform ◄─ domains ◄─ shells`) is *enforced*
by `scripts/check-layering.sh` — this page is the picture, not the police.

## Layer overview

One node per layer (domains shown individually); edge labels count the
underlying crate-to-crate dependencies, drawn in full in the next diagram.

```mermaid
flowchart LR
  G_shell["Shells — composition roots<br/>6 crates"]:::shell
  G_assessment["assessment domain<br/>1 crate"]:::domain
  G_patrolling["patrolling domain<br/>1 crate"]:::domain
  G_references["references domain<br/>1 crate"]:::domain
  G_hybrid["sp42-core — hybrid, being retired (ADR-0013)"]:::hybrid
  G_platform["Platform — mechanisms, primitives, contracts<br/>10 crates"]:::platform
  G_assessment -->|1 dep| G_references
  G_hybrid -->|1 dep| G_patrolling
  G_hybrid -->|1 dep| G_references
  G_patrolling -->|4 deps| G_platform
  G_references -->|3 deps| G_platform
  G_shell -->|1 dep| G_assessment
  G_shell -->|5 deps| G_hybrid
  G_shell -->|5 deps| G_patrolling
  G_shell -->|26 deps| G_platform
  G_shell -->|3 deps| G_references
  classDef shell fill:#fef3c7,stroke:#b45309,color:#111
  classDef domain fill:#dcfce7,stroke:#15803d,color:#111
  classDef platform fill:#dbeafe,stroke:#1d4ed8,color:#111
  classDef hybrid fill:#fee2e2,stroke:#b91c1c,color:#111,stroke-dasharray: 4 3
```

## Crate-level map

```mermaid
flowchart TB
  subgraph SHELLS["Shells — composition roots"]
    sp42_app["sp42-app<br/>ADR-0004 … +9 more ADRs"]:::shell
    sp42_cli["sp42-cli<br/>ADR-0004 … +5 more ADRs"]:::shell
    sp42_desktop["sp42-desktop<br/>ADR-0004 … +4 more ADRs"]:::shell
    sp42_devtools["sp42-devtools<br/>ADR-0004, ADR-0013"]:::shell
    sp42_mcp["sp42-mcp<br/>ADR-0016, ADR-0018"]:::shell
    sp42_server["sp42-server<br/>ADR-0003 … +12 more ADRs"]:::shell
  end
  subgraph DOMAINS["Domains — policy, config, workflow"]
    subgraph DOM_assessment["assessment"]
      sp42_assessment["sp42-assessment"]:::domain
    end
    subgraph DOM_patrolling["patrolling"]
      sp42_patrol["sp42-patrol<br/>ADR-0013 … +3 more ADRs"]:::domain
    end
    subgraph DOM_references["references"]
      sp42_citation["sp42-citation<br/>ADR-0013, ADR-0019, ADR-0024"]:::domain
    end
  end
  subgraph HYBRID["Hybrid — being split and retired (ADR-0013)"]
    sp42_core["sp42-core<br/>ADR-0001 … +13 more ADRs"]:::hybrid
  end
  subgraph PLATFORM["Platform — mechanisms, primitives, contracts"]
    sp42_coordination["sp42-coordination<br/>ADR-0004, ADR-0013, ADR-0023"]:::platform
    sp42_fetch["sp42-fetch<br/>ADR-0013 … +5 more ADRs"]:::platform
    sp42_inference["sp42-inference<br/>ADR-0011, ADR-0013, ADR-0015"]:::platform
    sp42_live["sp42-live<br/>ADR-0004 … +3 more ADRs"]:::platform
    sp42_parsoid["sp42-parsoid"]:::platform
    sp42_platform["sp42-platform<br/>ADR-0013 … +12 more ADRs"]:::platform
    sp42_reporting["sp42-reporting<br/>ADR-0004 … +4 more ADRs"]:::platform
    sp42_types["sp42-types<br/>ADR-0004 … +13 more ADRs"]:::platform
    sp42_ui["sp42-ui<br/>ADR-0005"]:::platform
    sp42_wiki["sp42-wiki<br/>ADR-0004 … +4 more ADRs"]:::platform
  end
  sp42_app --> sp42_citation
  sp42_app --> sp42_coordination
  sp42_app --> sp42_core
  sp42_app --> sp42_live
  sp42_app --> sp42_patrol
  sp42_app --> sp42_reporting
  sp42_app --> sp42_ui
  sp42_assessment --> sp42_citation
  sp42_citation --> sp42_platform
  sp42_citation --> sp42_reporting
  sp42_cli --> sp42_assessment
  sp42_cli --> sp42_citation
  sp42_cli --> sp42_core
  sp42_cli --> sp42_devtools
  sp42_cli --> sp42_fetch
  sp42_cli --> sp42_inference
  sp42_cli --> sp42_patrol
  sp42_coordination --> sp42_platform
  sp42_core --> sp42_citation
  sp42_core --> sp42_patrol
  sp42_desktop --> sp42_core
  sp42_desktop --> sp42_devtools
  sp42_desktop --> sp42_patrol
  sp42_devtools --> sp42_coordination
  sp42_devtools --> sp42_core
  sp42_devtools --> sp42_live
  sp42_devtools --> sp42_patrol
  sp42_devtools --> sp42_wiki
  sp42_live --> sp42_platform
  sp42_mcp --> sp42_citation
  sp42_mcp --> sp42_fetch
  sp42_mcp --> sp42_inference
  sp42_mcp --> sp42_parsoid
  sp42_mcp --> sp42_platform
  sp42_mcp --> sp42_wiki
  sp42_parsoid --> sp42_platform
  sp42_patrol --> sp42_coordination
  sp42_patrol --> sp42_live
  sp42_patrol --> sp42_platform
  sp42_patrol --> sp42_reporting
  sp42_reporting --> sp42_coordination
  sp42_reporting --> sp42_live
  sp42_reporting --> sp42_platform
  sp42_server --> sp42_coordination
  sp42_server --> sp42_core
  sp42_server --> sp42_fetch
  sp42_server --> sp42_inference
  sp42_server --> sp42_live
  sp42_server --> sp42_parsoid
  sp42_server --> sp42_patrol
  sp42_server --> sp42_reporting
  sp42_server --> sp42_wiki
  sp42_wiki --> sp42_platform
  classDef shell fill:#fef3c7,stroke:#b45309,color:#111
  classDef domain fill:#dcfce7,stroke:#15803d,color:#111
  classDef platform fill:#dbeafe,stroke:#1d4ed8,color:#111
  classDef hybrid fill:#fee2e2,stroke:#b91c1c,color:#111,stroke-dasharray: 4 3
```

Reading notes:

- Edges into `sp42-types` are omitted — every crate depends on it.
- `sp42-core` is the documented hybrid exemption from ADR-0013: a re-export
  facade being split into platform/domain crates and retired.
- Node annotations list the ADRs that name the crate.

## Decision coverage by crate

| Crate | Layer | ADRs that name it | PRDs that name it | Notes |
|---|---|---|---|---|
| `sp42-app` | shell | [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0005](adr/0005-design-system-shared-component-layer.md), [ADR-0008](../domains/references/adr/0008-citation-verification-contract.md), [ADR-0010](adr/0010-operator-confirmed-content-proposals.md), [ADR-0012](adr/0012-frontend-e2e-testing-approach.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0026](adr/0026-intake-contract.md), [ADR-0032](adr/0032-rendered-revision-html-trust-boundary.md), [ADR-0034](adr/0034-execute-browser-shell-tests.md), [ADR-0036](adr/0036-module-boundaries.md) | [PRD-0002](../domains/patrolling/prd/0002-patrol-review-workflow.md), [PRD-0006](../domains/patrolling/prd/0006-multi-operator-coordination.md), [PRD-0010](../domains/references/prd/0010-citation-verification-mcp-surface.md), [PRD-0014](../domains/references/prd/0014-citation-repair-insertion-browser-surface.md) |  |
| `sp42-assessment` | domain | — | [PRD-0016](../domains/assessment/prd/0016-ga-evidence-appendix-renderer.md) |  |
| `sp42-citation` | domain | [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0019](../domains/references/adr/0019-cached-page-reverification.md), [ADR-0024](../domains/references/adr/0024-open-library-internet-archive-read-contract.md) | [PRD-0001](../domains/references/prd/0001-citation-verification.md), [PRD-0008](../domains/references/prd/0008-bare-url-repair.md), [PRD-0010](../domains/references/prd/0010-citation-verification-mcp-surface.md), [PRD-0014](../domains/references/prd/0014-citation-repair-insertion-browser-surface.md), [PRD-0016](../domains/assessment/prd/0016-ga-evidence-appendix-renderer.md), [PRD-0017](../domains/references/prd/0017-interactive-review-sessions.md) |  |
| `sp42-cli` | shell | [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0005](adr/0005-design-system-shared-component-layer.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0015](../domains/references/adr/0015-rules-compliant-read-only-fetch-edge.md), [ADR-0018](../domains/references/adr/0018-review-session-bridge-contract.md), [ADR-0026](adr/0026-intake-contract.md) | [PRD-0001](../domains/references/prd/0001-citation-verification.md), [PRD-0017](../domains/references/prd/0017-interactive-review-sessions.md) |  |
| `sp42-coordination` | platform | [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0023](adr/0023-coordination-contract.md) | [PRD-0006](../domains/patrolling/prd/0006-multi-operator-coordination.md), [PRD-0017](../domains/references/prd/0017-interactive-review-sessions.md) |  |
| `sp42-core` | hybrid | [ADR-0001](adr/0001-foundational-decisions.md), [ADR-0003](adr/0003-node-anchored-wikitext-editing.md), [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0005](adr/0005-design-system-shared-component-layer.md), [ADR-0006](adr/0006-using-llms.md), [ADR-0007](../domains/references/adr/0007-citation-verification-semantics.md), [ADR-0008](../domains/references/adr/0008-citation-verification-contract.md), [ADR-0009](../domains/references/adr/0009-citation-source-snapshot-storage.md), [ADR-0010](adr/0010-operator-confirmed-content-proposals.md), [ADR-0011](../domains/references/adr/0011-article-citation-verification.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0015](../domains/references/adr/0015-rules-compliant-read-only-fetch-edge.md), [ADR-0021](adr/0021-scoring-and-ranking-contract.md), [ADR-0032](adr/0032-rendered-revision-html-trust-boundary.md) | [PRD-0001](../domains/references/prd/0001-citation-verification.md), [PRD-0002](../domains/patrolling/prd/0002-patrol-review-workflow.md), [PRD-0004](../domains/patrolling/prd/0004-reviewer-actions-on-wikimedia.md), [PRD-0005](../domains/patrolling/prd/0005-operator-identity-and-session.md), [PRD-0007](../domains/references/prd/0007-llm-output-benchmarking.md), [PRD-0015](../domains/assessment/prd/0015-article-stability-signal.md), [PRD-0016](../domains/assessment/prd/0016-ga-evidence-appendix-renderer.md) | Hybrid exemption — re-export facade being split into platform/domain crates and retired ([ADR-0013](adr/0013-layered-platform-domain-architecture.md)) |
| `sp42-desktop` | shell | [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0005](adr/0005-design-system-shared-component-layer.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0026](adr/0026-intake-contract.md), [ADR-0034](adr/0034-execute-browser-shell-tests.md) | — |  |
| `sp42-devtools` | shell | [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md) | [PRD-0006](../domains/patrolling/prd/0006-multi-operator-coordination.md) |  |
| `sp42-fetch` | platform | [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0015](../domains/references/adr/0015-rules-compliant-read-only-fetch-edge.md), [ADR-0024](../domains/references/adr/0024-open-library-internet-archive-read-contract.md), [ADR-0025](../domains/references/adr/0025-open-library-apply-contract.md), [ADR-0026](adr/0026-intake-contract.md), [ADR-0032](adr/0032-rendered-revision-html-trust-boundary.md) | — |  |
| `sp42-inference` | platform | [ADR-0011](../domains/references/adr/0011-article-citation-verification.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0015](../domains/references/adr/0015-rules-compliant-read-only-fetch-edge.md) | — |  |
| `sp42-live` | platform | [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0020](../domains/patrolling/adr/0020-live-operator-view-contract.md), [ADR-0026](adr/0026-intake-contract.md) | [PRD-0002](../domains/patrolling/prd/0002-patrol-review-workflow.md), [PRD-0004](../domains/patrolling/prd/0004-reviewer-actions-on-wikimedia.md) |  |
| `sp42-mcp` | shell | [ADR-0016](adr/0016-wikidata-entity-content-model.md), [ADR-0018](../domains/references/adr/0018-review-session-bridge-contract.md) | [PRD-0001](../domains/references/prd/0001-citation-verification.md), [PRD-0010](../domains/references/prd/0010-citation-verification-mcp-surface.md), [PRD-0017](../domains/references/prd/0017-interactive-review-sessions.md) |  |
| `sp42-parsoid` | platform | — | — |  |
| `sp42-patrol` | domain | [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0020](../domains/patrolling/adr/0020-live-operator-view-contract.md), [ADR-0021](adr/0021-scoring-and-ranking-contract.md), [ADR-0027](adr/0027-content-lifecycle-contract.md) | — |  |
| `sp42-platform` | platform | [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0016](adr/0016-wikidata-entity-content-model.md), [ADR-0017](adr/0017-wikidata-statement-proposal-write-contract.md), [ADR-0018](../domains/references/adr/0018-review-session-bridge-contract.md), [ADR-0020](../domains/patrolling/adr/0020-live-operator-view-contract.md), [ADR-0021](adr/0021-scoring-and-ranking-contract.md), [ADR-0022](adr/0022-reviewer-action-contract.md), [ADR-0023](adr/0023-coordination-contract.md), [ADR-0026](adr/0026-intake-contract.md), [ADR-0027](adr/0027-content-lifecycle-contract.md), [ADR-0028](adr/0028-deterministic-eligibility-gate-contract.md), [ADR-0029](adr/0029-deterministic-quality-gate-contract.md), [ADR-0032](adr/0032-rendered-revision-html-trust-boundary.md) | [PRD-0017](../domains/references/prd/0017-interactive-review-sessions.md) |  |
| `sp42-reporting` | platform | [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0008](../domains/references/adr/0008-citation-verification-contract.md), [ADR-0009](../domains/references/adr/0009-citation-source-snapshot-storage.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0016](adr/0016-wikidata-entity-content-model.md) | [PRD-0002](../domains/patrolling/prd/0002-patrol-review-workflow.md), [PRD-0016](../domains/assessment/prd/0016-ga-evidence-appendix-renderer.md) |  |
| `sp42-server` | shell | [ADR-0003](adr/0003-node-anchored-wikitext-editing.md), [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0005](adr/0005-design-system-shared-component-layer.md), [ADR-0008](../domains/references/adr/0008-citation-verification-contract.md), [ADR-0009](../domains/references/adr/0009-citation-source-snapshot-storage.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0015](../domains/references/adr/0015-rules-compliant-read-only-fetch-edge.md), [ADR-0020](../domains/patrolling/adr/0020-live-operator-view-contract.md), [ADR-0022](adr/0022-reviewer-action-contract.md), [ADR-0023](adr/0023-coordination-contract.md), [ADR-0026](adr/0026-intake-contract.md), [ADR-0033](adr/0033-content-security-policy.md), [ADR-0036](adr/0036-module-boundaries.md) | [PRD-0001](../domains/references/prd/0001-citation-verification.md), [PRD-0002](../domains/patrolling/prd/0002-patrol-review-workflow.md), [PRD-0003](../domains/patrolling/prd/0003-edit-scoring-and-queue-ranking.md), [PRD-0004](../domains/patrolling/prd/0004-reviewer-actions-on-wikimedia.md), [PRD-0005](../domains/patrolling/prd/0005-operator-identity-and-session.md), [PRD-0006](../domains/patrolling/prd/0006-multi-operator-coordination.md), [PRD-0008](../domains/references/prd/0008-bare-url-repair.md), [PRD-0014](../domains/references/prd/0014-citation-repair-insertion-browser-surface.md), [PRD-0017](../domains/references/prd/0017-interactive-review-sessions.md) |  |
| `sp42-types` | platform | [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0005](adr/0005-design-system-shared-component-layer.md), [ADR-0008](../domains/references/adr/0008-citation-verification-contract.md), [ADR-0009](../domains/references/adr/0009-citation-source-snapshot-storage.md), [ADR-0011](../domains/references/adr/0011-article-citation-verification.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0015](../domains/references/adr/0015-rules-compliant-read-only-fetch-edge.md), [ADR-0016](adr/0016-wikidata-entity-content-model.md), [ADR-0017](adr/0017-wikidata-statement-proposal-write-contract.md), [ADR-0023](adr/0023-coordination-contract.md), [ADR-0026](adr/0026-intake-contract.md), [ADR-0027](adr/0027-content-lifecycle-contract.md), [ADR-0028](adr/0028-deterministic-eligibility-gate-contract.md), [ADR-0029](adr/0029-deterministic-quality-gate-contract.md) | — |  |
| `sp42-ui` | platform | [ADR-0005](adr/0005-design-system-shared-component-layer.md) | — |  |
| `sp42-wiki` | platform | [ADR-0004](adr/0004-crate-boundary-collaboration-model.md), [ADR-0005](adr/0005-design-system-shared-component-layer.md), [ADR-0013](adr/0013-layered-platform-domain-architecture.md), [ADR-0014](adr/0014-wikimedia-oauth-and-any-project.md), [ADR-0026](adr/0026-intake-contract.md) | [PRD-0005](../domains/patrolling/prd/0005-operator-identity-and-session.md) |  |

## ADR index

| ADR | Title | Summary | Status | Home | Crates it names |
|---|---|---|---|---|---|
| [ADR-0001](adr/0001-foundational-decisions.md) | Foundational architectural decisions | SP42's founding architectural choices — a bundle of ten independent decisions (stack, license, first wiki, hosting, I/O posture, data source, ML provider); foundational enough that contributors and tools should read it in full rather than rely on this line. | Accepted | platform | `sp42-core` |
| [ADR-0002](adr/0002-local-dev-auth-bridge.md) | Local dev-auth bridge contract | In local development, operator identity comes from a dev-auth bridge whose session is minted by a canonical empty-JSON `POST /dev/auth/session/bootstrap`, standing in for Wikimedia OAuth so the rest of the stack sees a real server-derived session. | Accepted | platform | — |
| [ADR-0003](adr/0003-node-anchored-wikitext-editing.md) | Node-anchored wikitext editing for content actions | Content edits mutate wikitext through a `WikitextEditor` trait that addresses `<ref>`/citation nodes by document-order ordinal, re-grounds on the expected node text and refuses (not throws) on drift or out-of-range, and re-serializes the page losslessly. | Accepted | platform | `sp42-core`, `sp42-server` |
| [ADR-0004](adr/0004-crate-boundary-collaboration-model.md) | Crate boundaries for collaborative feature ownership | SP42 uses Rust workspace crates as bounded-context and code-review ownership boundaries, so large features are developed and reviewed along crate seams. | Accepted | platform | `sp42-app`, `sp42-cli`, `sp42-coordination`, `sp42-core`, `sp42-desktop`, `sp42-devtools`, `sp42-live`, `sp42-reporting`, `sp42-server`, `sp42-types`, `sp42-wiki` |
| [ADR-0005](adr/0005-design-system-shared-component-layer.md) | Design system and shared component layer (`sp42-ui`) | A presentation-only `sp42-ui` crate is the single source of the design system (tokens, atoms, primitives) that shells consume; it takes no domain dependency, and the design contract is enforced mechanically rather than by prose. Promoted from Proposed on 2026-09-28: the decision is settled and implemented — `sp42-ui` carries 11 primitive modules (107 public types) and `scripts/check-design-system.sh` enforces the gate. | Accepted | platform | `sp42-app`, `sp42-cli`, `sp42-core`, `sp42-desktop`, `sp42-server`, `sp42-types`, `sp42-ui`, `sp42-wiki` |
| [ADR-0006](adr/0006-using-llms.md) | Using LLMs in SP42 — model panel, measured agreement, and the inference endpoint | Every LLM capability reaches models through a provider-agnostic `ModelClient` boundary as a multi-model panel whose surfaced answer is the voted result (skeptical tiebreaker); the only quantitative signal is measured panel agreement, never a model-reported confidence, and every invocation is fingerprinted for audit and replay. | Accepted | platform | `sp42-core` |
| [ADR-0007](../domains/references/adr/0007-citation-verification-semantics.md) | Citation verification verdict and anti-fabrication semantics | Citation verdicts are a closed two-axis set (availability vs support) with no model-reported confidence, gated by the load-bearing anti-fabrication invariant — no `Supported`/`Partial` without a verbatim, in-session-locatable passage — and are informational, never a Wikimedia action. | Accepted | references | `sp42-core` |
| [ADR-0008](../domains/references/adr/0008-citation-verification-contract.md) | Citation verification request/response contract | Citation verification exposes a read-only, versioned request/response contract that returns a `Finding` (never an action) from a (claim, source, revision) request, over a trait-based per-model edge behind the ADR-0006 `ModelClient` boundary. | Accepted | references | `sp42-app`, `sp42-core`, `sp42-reporting`, `sp42-server`, `sp42-types` |
| [ADR-0009](../domains/references/adr/0009-citation-source-snapshot-storage.md) | Source-snapshot storage for verification reproducibility | Verification is reproducible because two content-addressed, versioned records — a source snapshot and an immutable verdict record — are persisted behind a `Storage` trait, so a verdict replays deterministically by fixing the substrate and re-running the panel rather than trusting the model. | Accepted | references | `sp42-core`, `sp42-reporting`, `sp42-server`, `sp42-types` |
| [ADR-0010](adr/0010-operator-confirmed-content-proposals.md) | Operator-confirmed content proposals (propose/confirm) | Generated content edits follow a two-step propose/confirm pattern: a read-only proposal route computes the change and the operator explicitly confirms before it flows through the standard write path — nothing is written on proposal. | Accepted | platform | `sp42-app`, `sp42-core` |
| [ADR-0011](../domains/references/adr/0011-article-citation-verification.md) | Article-level citation verification (the review path) | Article-level citation review is a read-only route that extracts an article's citation use-sites and orchestrates per-use-site verification, layering the whole-article path over the single-use-site verdict contract (ADR-0007/0008), one result per use-site in document order. | Accepted | references | `sp42-core`, `sp42-inference`, `sp42-types` |
| [ADR-0012](adr/0012-frontend-e2e-testing-approach.md) | Frontend end-to-end testing approach | Frontend end-to-end tests use a Rust-native browser harness rather than Playwright/Node, keeping the E2E stack inside the all-Rust toolchain (ADR-0001). Remains Proposed as of 2026-09-28: ADR-0034 landed execution of the browser shell's *unit* tests (89 running under `wasm-pack`), but the end-to-end harness this ADR decides on is still unbuilt, so the decision itself is still open. | Proposed | platform | `sp42-app` |
| [ADR-0013](adr/0013-layered-platform-domain-architecture.md) | Layered platform/domain architecture with mechanical enforcement | The workspace is three layers expressed as `crates/{platform,domains,shells}/` folders with a one-way dependency direction (platform ◄ domains ◄ shells), classified by a reuse-by-design rule and enforced mechanically by `check-layering.sh`. | Accepted | platform | `sp42-app`, `sp42-citation`, `sp42-cli`, `sp42-coordination`, `sp42-core`, `sp42-desktop`, `sp42-devtools`, `sp42-fetch`, `sp42-inference`, `sp42-live`, `sp42-patrol`, `sp42-platform`, `sp42-reporting`, `sp42-server`, `sp42-types`, `sp42-wiki` |
| [ADR-0014](adr/0014-wikimedia-oauth-and-any-project.md) | Required Wikimedia OAuth login + any-Wikimedia-project resolution | Login is required via Wikimedia OAuth, and any Wikimedia project resolves from a vendored SiteMatrix snapshot (`dbname → base url`) under a universal default scoring policy, so SP42 works across projects without per-wiki configuration. | Accepted | platform | `sp42-wiki` |
| [ADR-0015](../domains/references/adr/0015-rules-compliant-read-only-fetch-edge.md) | Rules-compliant read-only fetch edge | All outbound source fetching goes through one read-only, rules-compliant fetch edge in a dependency-light `sp42-fetch` crate, so robots/rate/redirect and anti-bot policy is enforced in a single audited place and nothing else fetches arbitrary URLs directly. | Accepted | references | `sp42-cli`, `sp42-core`, `sp42-fetch`, `sp42-inference`, `sp42-server`, `sp42-types` |
| [ADR-0016](adr/0016-wikidata-entity-content-model.md) | Wikidata entity content-model — revision read, `EntityDiff`, and content-model routing | Wikidata support treats the content model as a first-class per-revision fact, adding an additive `EntityDiff` and content-model routing so entity revisions are read and diffed alongside wikitext without disturbing the wikitext path. Promoted from Proposed on 2026-09-28: the decision is settled and implemented end to end — the `wikibase` module, the `/operator/content-diff` route, and the browser `EntityDiffViewer` all ship. | Accepted | platform | `sp42-mcp`, `sp42-platform`, `sp42-reporting`, `sp42-types` |
| [ADR-0017](adr/0017-wikidata-statement-proposal-write-contract.md) | Wikidata statement-proposal write contract | Wikidata statement writes reuse ADR-0010's propose/confirm shape with a Wikidata-specific locator and statement payload, so proposing and confirming a statement change follows the same operator-confirmed, nothing-written-on-proposal path as wikitext edits. | Proposed | platform | `sp42-platform`, `sp42-types` |
| [ADR-0018](../domains/references/adr/0018-review-session-bridge-contract.md) | Review-session bridge contract and store placement | A review session is a durable, server-owned store of agent findings and operator replies bridged over a WebSocket contract, so an interrupted or handed-off review keeps its thread. Promoted from Proposed on 2026-09-28: the decision is settled and implemented — `sp42-platform/src/review_session.rs`, the server `review_routes`, and the CLI review-session modes ship. PRD-0017 remains Draft, which is a separate document with its own scope. | Accepted | references | `sp42-cli`, `sp42-mcp`, `sp42-platform` |
| [ADR-0019](../domains/references/adr/0019-cached-page-reverification.md) | Cached page re-verification | Re-verification reuses the session-cached source bodies and cached verdicts for citations whose content is unchanged, so a second pass over a page does not refetch. Remains Proposed as of 2026-09-28: no cache type is implemented yet (`sp42-citation` has no verdict or source-body cache), so the decision is still open rather than merely unimplemented. | Proposed | references | `sp42-citation` |
| [ADR-0020](../domains/patrolling/adr/0020-live-operator-view-contract.md) | Live-operator-view contract — the server-assembled patrol payload | The operator review workbench reads one server-assembled `GET /operator/live/{wiki_id}` payload — queue, selected diff, scoring, and ready-to-POST action preflight, resolved server-side in dependency order — so the client gets one consistent snapshot and never reproduces the assembly. | Accepted | patrolling | `sp42-live`, `sp42-patrol`, `sp42-platform`, `sp42-server` |
| [ADR-0021](adr/0021-scoring-and-ranking-contract.md) | Scoring and ranking contract — composite score, policy schema, compile step | Edit scores are itemized explanations (a signed contribution per signal, integer total, no model confidence); all tuning lives in versioned per-wiki policy files compiled to a hot-path struct, and the queue ranks deterministically on the total — the mechanism is platform, the signal catalogue is patrolling-specific today. | Accepted | platform | `sp42-core`, `sp42-patrol`, `sp42-platform` |
| [ADR-0022](adr/0022-reviewer-action-contract.md) | Reviewer-action contract — dispositions, execute route, tokens, CSRF/baserevid | Reviewer dispositions execute through one capability-gated `POST /dev/actions/execute` route that acquires MediaWiki tokens server-side just-in-time (no token material on the wire), enforces app-layer CSRF plus `baserevid` binding, and refuses with zero writes on drift. | Accepted | platform | `sp42-platform`, `sp42-server` |
| [ADR-0023](adr/0023-coordination-contract.md) | Coordination contract — message kinds, relay, room state, wire codec | Multi-operator coordination is six message kinds relayed through a server-authoritative hub (authenticated actor rewriting, echo suppression, no backfill) and folded by one deterministic last-writer-wins-until-pinned reducer run identically on client and server, framed as MessagePack over an injectable `WebSocket` trait. | Accepted | platform | `sp42-coordination`, `sp42-platform`, `sp42-server`, `sp42-types` |
| [ADR-0024](../domains/references/adr/0024-open-library-internet-archive-read-contract.md) | Open Library / Internet Archive read contract | A book citation's ISBN resolves to an Open Library catalog record and, when available, an Internet Archive scan or search-inside snippet, entirely through documented read-only endpoints — never the Open Library route that can trigger a write-side import. Promoted from Proposed on 2026-09-28: the decision is settled and implemented — the Open Library Books/Read lanes and the Internet Archive search-inside grounding ship in `sp42-citation`. | Accepted | references | `sp42-citation`, `sp42-fetch` |
| [ADR-0025](../domains/references/adr/0025-open-library-apply-contract.md) | Open Library apply contract (operator-confirmed enrichment writes) | A confirmed field-level Open Library record enrichment transfers ADR-0010's propose/confirm/refuse-on-drift discipline to Open Library's usergroup-gated write API — replaying exactly what the operator confirmed and refusing on revision drift, with no CSRF protection or server-side conflict detection to lean on upstream. Promoted from Proposed on 2026-09-28: the *contract* is settled and the mechanism ships (`openlibrary_apply.rs`, 1,097 lines). The write lane is deliberately disabled and unwired pending this ADR's own enablement gate, which is a recorded implementation state, not an open question about the decision. | Accepted | references | `sp42-fetch` |
| [ADR-0026](adr/0026-intake-contract.md) | Intake contract — data-driven event filtering, composable rule trees, wiki-relative capability resolution | Intake narrows a raw stream or composed query down to what a workflow should even consider, before any gate runs: a composable condition-tree engine over a generic item envelope, always loaded behind a safe broad baseline, wiki-parameterized through a confirmed capability profile, and failing closed and loud on misconfiguration. | Accepted | platform | `sp42-app`, `sp42-cli`, `sp42-desktop`, `sp42-fetch`, `sp42-live`, `sp42-platform`, `sp42-server`, `sp42-types`, `sp42-wiki` |
| [ADR-0027](adr/0027-content-lifecycle-contract.md) | Content lifecycle contract — canonical state, append-only transition log, transition-triggered re-entry | Every reviewable item gets one durable, cross-domain lifecycle record — a current state plus an append-only transition log — that any gate can query for a prior verdict and any workflow can watch for a specific transition to automatically re-trigger, replacing the hardcoded, patrol-only state that `LiveOperatorView` improvises today. | Accepted | platform | `sp42-patrol`, `sp42-platform`, `sp42-types` |
| [ADR-0028](adr/0028-deterministic-eligibility-gate-contract.md) | Deterministic eligibility gate contract — capability-gated verdicts, open outcome vocabulary, ruleset composition over the intake engine, gate chaining | The eligibility gate is a platform gate type at a different altitude from intake and structurally separate from both scoring (ADR-0021) and any future stochastic gate: it evaluates an already-admitted item against a named ruleset composed from intake's own condition tree plus a prior-outcome reference, producing a reproducible, capability-gated, per-ruleset-keyed verdict recorded on `ContentLifecycle` (ADR-0027), with a disallowed-reasons blocklist and intake's fail-closed linting. | Accepted | platform | `sp42-platform`, `sp42-types` |
| [ADR-0029](adr/0029-deterministic-quality-gate-contract.md) | Deterministic quality gate contract — promotion verdicts, shared resolution vocabulary with the eligibility gate, per-project ruleset optionality | The quality gate is a platform gate type at the same altitude as eligibility (ADR-0028) but structurally separate from it and from any future stochastic quality gate: it evaluates an already-admitted item's candidacy for a project-defined promotion tier against a ruleset composed from intake's condition tree plus `PriorOutcome`, reusing `ResolutionClass` verbatim, with every tier a per-project opt-in rather than an assumed universal. | Accepted | platform | `sp42-platform`, `sp42-types` |
| [ADR-0030](adr/0030-reviewable-item-identity.md) | Reviewable item identity — one opaque, revision-independent, lane-agnostic identity for every subject under review | Everything a gate records a verdict about is addressed by one `ReviewableItemId` — opaque, globally unique, minted at intake admission, unchanged by edits, and carrying no review lane — so a page, draft, nomination, or investigation case has a single durable identity that its whole transition history accumulates under. | Accepted | platform | — |
| [ADR-0031](adr/0031-verdict-reason.md) | Verdict reason — a static policy-legible code plus localizable text, so a blocklist never has to match prose | A verdict's reasons carry a statically declared, per-ruleset machine-legible code plus text rendered from a per-project, per-language catalog keyed by that same code, so a disallowed-reasons blocklist is decidable at config-lint time and means the same thing on every wiki regardless of the language its reviewers write in. | Accepted | platform | — |
| [ADR-0032](adr/0032-rendered-revision-html-trust-boundary.md) | Rendered-revision HTML trust boundary | Rendered wiki-revision HTML crosses a trust boundary at the server fetch edge and must pass an allowlist sanitizer before it can reach any review surface; the sanitizer lives in `sp42-fetch` and the value is carried by a construction-only type. | Accepted | platform | `sp42-app`, `sp42-core`, `sp42-fetch`, `sp42-platform` |
| [ADR-0033](adr/0033-content-security-policy.md) | Content-Security-Policy for the browser, server, and desktop shell | Every SP42 response carries a restrictive Content-Security-Policy, and the desktop shell's CSP drops `'unsafe-eval'` and the blanket `https:`/`wss:` connect-src scheme-sources that let injected script exfiltrate to any host; removing `'unsafe-inline'` from `script-src` is the tracked next step. | Accepted | platform | `sp42-server` |
| [ADR-0034](adr/0034-execute-browser-shell-tests.md) | Execute the browser shell's unit tests | The browser shell's `wasm`-gated unit tests are declared with `#[wasm_bindgen_test]` and executed by a new `scripts/check-wasm-tests.sh` in CI (and in `pre-commit` when `sp42-app` changes), replacing a compile-only check that let 88 tests be counted as covered while never running. | Accepted | platform | `sp42-app`, `sp42-desktop` |
| [ADR-0035](adr/0035-validate-runtime-inputs-at-the-edge.md) | Validate runtime inputs at the edge | Parse operator settings at startup and validate incoming records before they affect state, while preserving wire formats and excluding sensitive data from diagnostics. | Proposed for maintainer review | platform | — |
| [ADR-0036](adr/0036-module-boundaries.md) | Module dependencies inside SP42 crates | Keep stored records independent of handlers, hide concrete clients behind read interfaces, and keep wire request construction outside view closures. | Proposed for maintainer review | platform | `sp42-app`, `sp42-server` |

## PRD index

| PRD | Title | State | Domain | ADRs it references |
|---|---|---|---|---|
| [PRD-0001](../domains/references/prd/0001-citation-verification.md) | Citation verification — initial implementation | Draft | references | ADR-0006, ADR-0007, ADR-0008, ADR-0009 |
| [PRD-0002](../domains/patrolling/prd/0002-patrol-review-workflow.md) | Patrol review workflow | Implemented | patrolling | ADR-0001, ADR-0002, ADR-0003, ADR-0020 |
| [PRD-0003](../domains/patrolling/prd/0003-edit-scoring-and-queue-ranking.md) | Edit scoring and queue ranking | Implemented | patrolling | ADR-0001, ADR-0021 |
| [PRD-0004](../domains/patrolling/prd/0004-reviewer-actions-on-wikimedia.md) | Reviewer actions on Wikimedia | Implemented | patrolling | ADR-0003, ADR-0022 |
| [PRD-0005](../domains/patrolling/prd/0005-operator-identity-and-session.md) | Operator identity and session | Implemented | patrolling | ADR-0002 |
| [PRD-0006](../domains/patrolling/prd/0006-multi-operator-coordination.md) | Multi-operator coordination | Implemented | patrolling | ADR-0001, ADR-0023 |
| [PRD-0007](../domains/references/prd/0007-llm-output-benchmarking.md) | LLM output-quality benchmarking | Accepted | references | ADR-0007, ADR-0010 |
| [PRD-0008](../domains/references/prd/0008-bare-url-repair.md) | Bare-URL repair | Accepted | references | ADR-0002, ADR-0003, ADR-0010 |
| [PRD-0009](../domains/references/prd/0009-book-citation-grounding-and-open-library-enrichment.md) | Book-citation grounding and Open Library enrichment | Draft | references | ADR-0004, ADR-0006, ADR-0007, ADR-0009, ADR-0010, ADR-0011, ADR-0017, ADR-0024, ADR-0025 |
| [PRD-0010](../domains/references/prd/0010-citation-verification-mcp-surface.md) | Citation-verification agent surface (MCP) | Draft | references | ADR-0007, ADR-0008 |
| [PRD-0011](../domains/wikidata/prd/0011-wikidata-first-class-target.md) | Wikidata as a first-class SP42 target | Draft | wikidata | ADR-0003, ADR-0007, ADR-0009, ADR-0010, ADR-0014, ADR-0016, ADR-0017 |
| [PRD-0012](../domains/references/prd/0012-citation-insertion.md) | Citation insertion for unsourced claims | Discussion | references | ADR-0002, ADR-0003, ADR-0006, ADR-0010 |
| [PRD-0014](../domains/references/prd/0014-citation-repair-insertion-browser-surface.md) | Citation repair and insertion — browser surface | Accepted | references | ADR-0003, ADR-0006, ADR-0009, ADR-0010, ADR-0019 |
| [PRD-0015](../domains/assessment/prd/0015-article-stability-signal.md) | Article stability signal | Discussion | assessment | ADR-0006, ADR-0007, ADR-0009, ADR-0011, ADR-0014 |
| [PRD-0016](../domains/assessment/prd/0016-ga-evidence-appendix-renderer.md) | GA evidence appendix renderer | Implemented (MVP; criterion-5 arm staged on PRD-0015) | assessment | ADR-0003, ADR-0007, ADR-0010, ADR-0011, ADR-0013, ADR-0018 |
| [PRD-0017](../domains/references/prd/0017-interactive-review-sessions.md) | Interactive review sessions — agent↔operator feedback loop on a page | Draft | references | ADR-0018, ADR-0023 |
