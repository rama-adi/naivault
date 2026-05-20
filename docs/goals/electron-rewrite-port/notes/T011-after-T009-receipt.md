# T011 Judge Receipt After T009

Date: 2026-05-16 04:35:02 WITA

Decision: rejected

Rationale:
Revise before T010. T009 added the expected UI/API/test surface, but tag detail and gallery filters are still loaded-page behavior: the renderer passes filters while the native/backend thumbnail loading path ignores them. This makes tag/filter acceptance unreliable for paginated or large vaults, exactly where the performance/smoke phase would measure behavior.

Feature parity gaps:

- Full-result filtering/sorting/tag detail behavior across pagination.
- Complete tag counts for large vaults.
- Real native metadata-on-demand still returns null.
- Global remaining gaps: native create/open dialogs, E2E smoke, Swift fixture compatibility, performance records, non-PNG/HEIC parity, visual/browser QA.

Verification gaps:

- No test proves tag detail/filter results include matches outside the first loaded page.
- No E2E smoke, Swift-created vault fixture proof, performance/baseline records, browser visual QA, or non-PNG/HEIC parity proof.

Acceptance coverage delta:
T009 advanced tags/categories/inspector/filter UI and clipboard API from missing/partial to substantial with main/preload/renderer coverage, but `filters_sorting` and tag detail are not acceptance-complete for full paginated datasets.

Next worker package:
T014 should close the T009 correctness delta by making tag detail and gallery filters/sorting operate over the full result set before pagination, using existing native APIs where possible, and adding regression tests with matches outside the first page.
