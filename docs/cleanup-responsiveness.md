# Cleanup and responsiveness validation

Measured locally on 2026-09-11 with the existing 160-image temporary-vault fixture and the release native addon. The before run already included the connection timeout and cleanup work; this comparison isolates the later responsiveness changes rather than comparing against the original commit. Runs were not controlled production benchmarks, and concurrent test/build load differed.

| Operation | Before mean (ms) | After mean (ms) |
| --- | ---: | ---: |
| thumbnail_page_50 | 22.882 | 4.76 |
| filter_caption_search_full_result_set | 23.663 | 2.944 |
| tag_selection_caption_detail | 23.493 | 3.199 |
| category_thumbnail_page_50 | 12.665 | 3.897 |
| full_image_load | 11.484 | 0.776 |
| category_assignment_loop_20 | 7.124 | 8.05 |
| insert_delete_loop_20 | 25.972 | 35.086 |
| single_import_preview_and_insert | 2.042 | 3.091 |
| native_backend_create_open_close_temp_vault | 59.364 | 26.876 |

Read latency improved after removing the 10 ms accept polling interval. Eligible date/category filters now use SQL paging, while text/caption filters and restricted or older peers retain the existing fallback. Write/import samples did not show uniform throughput gains; the thumbnail change targets event-loop responsiveness, verified with a 4096×4096 PNG regression.

Compression preserves completed worker chunks across failure/reopen, skips already-converted payloads, and still retries final SQLite compaction. More frequent commits can add disk-sync overhead. No full-vault compression speedup or improved compression ratio is claimed.

Cleanup removes the unused worker gallery/filter path and native type contracts, dead backend caches, duplicated preload event modules, repeated maintenance-worker lifecycle code, and duplicate Rust schema/caption/codec logic. Legacy tables without foreign-key cascades retain explicit join cleanup.

React Doctor 0.7.8 full scans (schema 3, complete coverage): 0 errors before and after; warnings reduced from 32 to 28, score remained 67. Remaining warnings are existing frontend design/maintainability and dependency-policy suggestions; this pass does not claim a warning-free frontend.

Rust multicast discovery tests showed intermittent failure under parallel test execution and passed with serial test execution. The Electron smoke test now uses a temporary user-data profile so saved privacy settings cannot change assertions or tests write into a personal profile.

Final validation: production build and TypeScript checks passed; 118 main/preload/renderer/smoke tests, the performance fixture, 50 core Rust tests, 3 Node binding tests, and the Electron create/browse/filter/lock smoke test passed. ESLint, Oxlint, strict workspace Clippy, and changed TypeScript formatting checks passed.
