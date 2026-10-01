//! Release-mode store benchmark. Run with:
//!
//! ```sh
//! cargo test -p naivault-core --release -- --ignored --nocapture store_bench
//! ```
//!
//! Builds a file-backed 2000-image vault with NovelAI-shaped metadata, then
//! prints cold (first call) and median timings of the server's hot methods.
//! `STORE_BENCH_IMAGES` and `STORE_BENCH_RUNS` override the defaults, and
//! `STORE_BENCH_PRAGMAS` runs extra SQL on each connection (e.g.
//! `PRAGMA mmap_size=0; PRAGMA cache_size=-2000;`), and `STORE_BENCH_REMOTE=1`
//! treats the vault as being on a network filesystem (rollback journal
//! instead of WAL). `STORE_BENCH_POST_PRAGMAS` runs SQL after the store has
//! opened (and chosen its journal mode), e.g. `PRAGMA synchronous=OFF;`. `STORE_BENCH_MIGRATION=0` skips the final schema 2 -> 3
//! migration timing.

use super::*;
use rand::rngs::StdRng;
use rand::{Rng, RngCore, SeedableRng};
use std::time::Instant;

const VOCABULARY_SIZE: usize = 1500;
const THUMBNAIL_BYTES: usize = 16 * 1024;
const IMAGE_BYTES: usize = 96 * 1024;
const CATEGORY_COUNT: usize = 12;

fn env_usize(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn vocabulary() -> Vec<String> {
    const PARTS: [&str; 24] = [
        "hair", "eyes", "dress", "smile", "sky", "light", "long", "short", "blue", "red",
        "holding", "looking", "school", "uniform", "outdoors", "sitting", "standing", "hand",
        "flower", "night", "city", "water", "cat", "sword",
    ];
    (0..VOCABULARY_SIZE)
        .map(|idx| {
            let a = PARTS[idx % PARTS.len()];
            let b = PARTS[(idx / PARTS.len()) % PARTS.len()];
            format!("{a} {b} {idx}")
        })
        .collect()
}

/// Skewed draw: low indices (common tags like "1girl") dominate.
fn pick_tags<'a>(rng: &mut StdRng, vocab: &'a [String], count: usize) -> Vec<&'a str> {
    let mut picked = Vec::with_capacity(count);
    while picked.len() < count {
        let u: f64 = rng.r#gen();
        let idx = ((u * u * u) * vocab.len() as f64) as usize;
        let tag = vocab[idx.min(vocab.len() - 1)].as_str();
        if !picked.contains(&tag) {
            picked.push(tag);
        }
    }
    picked
}

fn novelai_metadata(rng: &mut StdRng, vocab: &[String]) -> String {
    let base_count = rng.gen_range(30..=60);
    let base = pick_tags(rng, vocab, base_count).join(", ");
    let chara_count = rng.gen_range(5..=15);
    let chara = pick_tags(rng, vocab, chara_count).join(", ");
    let uc = "lowres, artistic error, film grain, scan artifacts, worst quality, bad quality, \
              jpeg artifacts, very displeasing, chromatic aberration, dithering, halftone, \
              screentone, multiple views, logo, too many watermarks, negative space, blank page";
    serde_json::json!({
        "prompt": base,
        "steps": 28,
        "height": 1216,
        "width": 832,
        "scale": 5,
        "uncond_scale": 0,
        "cfg_rescale": 0,
        "seed": rng.r#gen::<u32>(),
        "n_samples": 1,
        "noise_schedule": "karras",
        "sampler": "k_euler_ancestral",
        "uc": uc,
        "v4_prompt": {
            "caption": {
                "base_caption": base,
                "char_captions": [{ "char_caption": chara, "centers": [{ "x": 0.5, "y": 0.5 }] }]
            },
            "use_coords": false,
            "use_order": true
        },
        "v4_negative_prompt": {
            "caption": {
                "base_caption": uc,
                "char_captions": [{ "char_caption": "", "centers": [{ "x": 0.5, "y": 0.5 }] }]
            },
            "legacy_uc": false
        }
    })
    .to_string()
}

fn random_bytes(rng: &mut StdRng, len: usize) -> Vec<u8> {
    let mut bytes = vec![0_u8; len];
    rng.fill_bytes(&mut bytes);
    bytes
}

struct Timing {
    name: String,
    cold_ms: f64,
    median_ms: f64,
}

fn time_op(name: &str, runs: usize, mut op: impl FnMut()) -> Timing {
    let mut samples = Vec::with_capacity(runs);
    for _ in 0..runs.max(1) {
        let start = Instant::now();
        op();
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let cold_ms = samples[0];
    samples.sort_by(f64::total_cmp);
    Timing {
        name: name.to_string(),
        cold_ms,
        median_ms: samples[samples.len() / 2],
    }
}

/// Opens the file the way the app does (`configure_connection`), plus any
/// extra `STORE_BENCH_PRAGMAS` for experiments such as WAL.
fn open_connection(path: &std::path::Path) -> Connection {
    let conn = Connection::open(path).expect("open vault file");
    crate::connection::configure_connection(&conn).expect("configure connection");
    if let Ok(pragmas) = std::env::var("STORE_BENCH_PRAGMAS") {
        conn.execute_batch(&pragmas).expect("bench pragmas");
    }
    conn
}

fn post_open(store: VaultStore) -> VaultStore {
    if let Ok(pragmas) = std::env::var("STORE_BENCH_POST_PRAGMAS") {
        store
            .conn
            .execute_batch(&pragmas)
            .expect("bench post pragmas");
    }
    store
}

fn open_store(path: &std::path::Path, lock_mode: LockMode) -> VaultStore {
    let conn = open_connection(path);
    post_open(match lock_mode {
        LockMode::Open => VaultStore::create(conn, lock_mode, None).expect("create open vault"),
        // Cheap KDF: unlock cost is paid once per session and is not under test.
        LockMode::MasterPassword => VaultStore::create_with_kdf(
            conn,
            lock_mode,
            Some("bench password"),
            KdfParams {
                memory_cost_kib: 8 * 1024,
                time_cost: 1,
                parallelism: 1,
            },
        )
        .expect("create password vault"),
    })
}

fn all_thumbnail_pages(store: &VaultStore, page_size: usize) -> usize {
    let mut offset = 0;
    let mut seen = 0;
    loop {
        let page = store
            .load_thumbnails(page_size, offset)
            .expect("thumbnail page");
        seen += page.items.len();
        match page.next_offset {
            Some(next) => offset = next,
            None => return seen,
        }
    }
}

fn all_summary_pages(store: &VaultStore, page_size: usize) -> usize {
    let mut offset = 0;
    let mut seen = 0;
    loop {
        let page = store
            .load_thumbnail_summary(page_size, offset, None)
            .expect("summary page");
        seen += page.items.len();
        match page.next_offset {
            Some(next) => offset = next,
            None => return seen,
        }
    }
}

fn run_bench(lock_mode: LockMode) {
    let image_count = env_usize("STORE_BENCH_IMAGES", 2000);
    let runs = env_usize("STORE_BENCH_RUNS", 7);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("bench.naivl");
    if std::env::var("STORE_BENCH_REMOTE").is_ok_and(|value| value == "1") {
        journal::FORCE_LOCAL_FILESYSTEM.with(|cell| cell.set(Some(false)));
    }
    let store = open_store(&path, lock_mode);
    let mut rng = StdRng::seed_from_u64(0x5eed);
    let vocab = vocabulary();

    let category_ids = (0..CATEGORY_COUNT)
        .map(|idx| {
            store
                .add_category(&format!("Category {idx}"))
                .expect("category")
        })
        .collect::<Vec<_>>();

    let mut image_ids = Vec::with_capacity(image_count);
    let insert_start = Instant::now();
    for idx in 0..image_count {
        let metadata = novelai_metadata(&mut rng, &vocab);
        let thumbnail = random_bytes(&mut rng, THUMBNAIL_BYTES);
        let image = random_bytes(&mut rng, IMAGE_BYTES);
        let id = store
            .insert_image(ImageInput {
                id: None,
                metadata_comment_json: &metadata,
                image_type: "png",
                image_bytes: &image,
                thumbnail_bytes: &thumbnail,
                // A few timestamp ties exercise the id tie-break.
                created_at: Some(1_700_000_000 + (idx as i64 / 2)),
            })
            .expect("insert image");
        image_ids.push(id);
    }
    let insert_ms = insert_start.elapsed().as_secs_f64() * 1000.0;

    for (idx, image_id) in image_ids.iter().enumerate() {
        if idx % 3 == 0 {
            let category = &category_ids[rng.gen_range(0..CATEGORY_COUNT)];
            store
                .assign_image_to_category(image_id, category)
                .expect("assign category");
            if idx % 9 == 0 {
                let second = &category_ids[rng.gen_range(0..CATEGORY_COUNT)];
                store
                    .assign_image_to_category(image_id, second)
                    .expect("assign second category");
            }
        }
    }

    // Reopen so the first timed call of each method starts cold, like a
    // freshly unlocked session.
    drop(store);
    let store = post_open(
        VaultStore::unlock(
            open_connection(&path),
            (lock_mode == LockMode::MasterPassword).then_some("bench password"),
        )
        .expect("unlock vault"),
    );

    let shuffled_ids = {
        let mut ids = image_ids.clone();
        for idx in (1..ids.len()).rev() {
            ids.swap(idx, rng.gen_range(0..=idx));
        }
        ids
    };
    let ids_100 = shuffled_ids.iter().take(100).cloned().collect::<Vec<_>>();
    let ids_1000 = shuffled_ids.iter().take(1000).cloned().collect::<Vec<_>>();
    let common_tag = vocab[0].clone();
    let caption_filter = ThumbnailSummaryFilter {
        min_created_at: None,
        sort: ThumbnailSummarySort::Newest,
        category_mode: ThumbnailSummaryCategoryMode::Any,
        category_ids: Vec::new(),
        caption_type: Some("generic".to_string()),
        caption_text: Some(common_tag),
        search: None,
    };
    let categorized_filter = ThumbnailSummaryFilter {
        min_created_at: Some(1_700_000_000 + image_count as i64 / 4),
        sort: ThumbnailSummarySort::Oldest,
        category_mode: ThumbnailSummaryCategoryMode::Categorized,
        category_ids: Vec::new(),
        caption_type: None,
        caption_text: None,
        search: None,
    };

    let mut timings = Vec::new();
    timings.push(time_op("load_thumbnails first page (100)", runs, || {
        store.load_thumbnails(100, 0).expect("page");
    }));
    timings.push(time_op("load_thumbnails all, pages of 100", runs, || {
        assert_eq!(all_thumbnail_pages(&store, 100), image_count);
    }));
    timings.push(time_op("load_thumbnails all, pages of 1000", runs, || {
        assert_eq!(all_thumbnail_pages(&store, 1000), image_count);
    }));
    timings.push(time_op("load_thumbnail x100 (one tile each)", runs, || {
        for id in &ids_100 {
            store.load_thumbnail(id).expect("thumbnail");
        }
    }));
    timings.push(time_op("link index rebuild", runs, || {
        store.invalidate_link_index();
        store.load_thumbnail_summary(1, 0, None).expect("summary");
    }));
    timings.push(time_op("load_thumbnails_by_ids (100)", runs, || {
        store
            .load_thumbnails_by_ids(&ids_100, 100, 0)
            .expect("by ids");
    }));
    timings.push(time_op(
        "load_thumbnails_by_category_id (100)",
        runs,
        || {
            store
                .load_thumbnails_by_category_id(&category_ids[0], 100, 0)
                .expect("by category");
        },
    ));
    timings.push(time_op("load_thumbnail_summary (100)", runs, || {
        store.load_thumbnail_summary(100, 0, None).expect("summary");
    }));
    timings.push(time_op(
        "load_thumbnail_summary all, pages of 1000",
        runs,
        || {
            assert_eq!(all_summary_pages(&store, 1000), image_count);
        },
    ));
    timings.push(time_op(
        "load_thumbnail_summary by category (1000)",
        runs,
        || {
            store
                .load_thumbnail_summary(1000, 0, Some(&category_ids[0]))
                .expect("summary by category");
        },
    ));
    timings.push(time_op(
        "load_thumbnail_summary_by_ids (1000)",
        runs,
        || {
            store
                .load_thumbnail_summary_by_ids(&ids_1000, 1000, 0)
                .expect("summary by ids");
        },
    ));
    timings.push(time_op(
        "filtered summary: caption tag (1000)",
        runs,
        || {
            store
                .load_filtered_thumbnail_summary(&caption_filter, 1000, 0, None)
                .expect("caption filter");
        },
    ));
    timings.push(time_op(
        "filtered summary: categorized+date (1000)",
        runs,
        || {
            store
                .load_filtered_thumbnail_summary(&categorized_filter, 1000, 0, None)
                .expect("categorized filter");
        },
    ));
    timings.push(time_op("load_tag_summaries", runs, || {
        store.load_tag_summaries().expect("tags");
    }));
    timings.push(time_op("load_tag_counts", runs, || {
        store.load_tag_counts(|_| true).expect("tag counts");
    }));
    let search_filter = ThumbnailSummaryFilter {
        sort: ThumbnailSummarySort::CaptionAsc,
        caption_type: None,
        caption_text: None,
        search: Some("Hair".to_string()),
        ..caption_filter.clone()
    };
    timings.push(time_op("search + caption sort, first 100", runs, || {
        store
            .load_filtered_thumbnail_summary(&search_filter, 100, 0, None)
            .expect("search");
    }));
    timings.push(time_op("load_categories", runs, || {
        store.load_categories().expect("categories");
    }));
    timings.push(time_op("find_image_ids_by_caption", runs, || {
        store
            .find_image_ids_by_caption("generic", &vocab[0])
            .expect("find by caption");
    }));
    timings.push(time_op("load_full_image_bytes x20", runs, || {
        for id in &ids_100[..20] {
            store.load_full_image_bytes(id).expect("full image");
        }
    }));
    timings.push(time_op("load_image_metadata_json x20", runs, || {
        for id in &ids_100[..20] {
            store.load_image_metadata_json(id).expect("metadata");
        }
    }));

    // The UI refetches everything after each change, so measure a mutation
    // followed by the full summary + thumbnail hydration it triggers.
    let mut assign_idx = 0;
    timings.push(time_op("assign + refetch summaries & thumbs", runs, || {
        let image_id = &shuffled_ids[assign_idx];
        let category = &category_ids[assign_idx % CATEGORY_COUNT];
        assign_idx += 1;
        store
            .assign_image_to_category(image_id, category)
            .expect("assign");
        assert_eq!(all_summary_pages(&store, 1000), image_count);
        assert_eq!(all_thumbnail_pages(&store, 1000), image_count);
    }));
    timings.push(time_op("assign_image_to_category x50", runs, || {
        for _ in 0..50 {
            let image_id = &shuffled_ids[assign_idx % shuffled_ids.len()];
            let category = &category_ids[assign_idx % CATEGORY_COUNT];
            assign_idx += 1;
            store
                .assign_image_to_category(image_id, category)
                .expect("assign");
        }
    }));
    timings.push(time_op("insert_image x10", runs, || {
        for _ in 0..10 {
            let metadata = novelai_metadata(&mut rng, &vocab);
            let thumbnail = random_bytes(&mut rng, THUMBNAIL_BYTES);
            let image = random_bytes(&mut rng, IMAGE_BYTES);
            store
                .insert_image(ImageInput {
                    id: None,
                    metadata_comment_json: &metadata,
                    image_type: "png",
                    image_bytes: &image,
                    thumbnail_bytes: &thumbnail,
                    created_at: Some(1_600_000_000),
                })
                .expect("insert image");
        }
    }));
    let mut delete_idx = 0;
    timings.push(time_op("delete_image x5", runs, || {
        for _ in 0..5 {
            assert!(
                store
                    .delete_image(&shuffled_ids[1000 + delete_idx])
                    .expect("delete")
            );
            delete_idx += 1;
        }
    }));

    let file_len = |path: &std::path::Path| std::fs::metadata(path).map_or(0, |m| m.len());
    let mut wal_path = path.as_os_str().to_owned();
    wal_path.push("-wal");
    let file_mb = (file_len(&path) + file_len(std::path::Path::new(&wal_path))) as f64 / 1e6;
    println!(
        "\n== store_bench: {} vault, {image_count} images, {runs} runs, {file_mb:.0} MB, journal {:?} ==",
        lock_mode.as_str(),
        store.journal_mode
    );
    println!(
        "setup insert: {insert_ms:.0} ms total, {:.2} ms/image",
        insert_ms / image_count as f64
    );
    store
        .with_link_index(|index| {
            let (captions, images, links) = index.counts();
            println!(
                "link index: {captions} captions, {images} images, {links} caption links, ~{:.1} MB heap",
                index.approx_heap_bytes() as f64 / 1e6
            );
            Ok(())
        })
        .expect("link index");
    println!("{:<44} {:>10} {:>10}", "operation", "cold ms", "median ms");
    for timing in timings {
        println!(
            "{:<44} {:>10.2} {:>10.2}",
            timing.name, timing.cold_ms, timing.median_ms
        );
    }

    if std::env::var("STORE_BENCH_MIGRATION").map_or(true, |value| value != "0") {
        // The schema 2 -> 3 migration as the app runs it: batches of 256
        // without v1 compatibility, which ends with a VACUUM.
        super::tests::downgrade_to_v2_layout(&store.conn);
        drop(store);
        let store = VaultStore::unlock(
            open_connection(&path),
            (lock_mode == LockMode::MasterPassword).then_some("bench password"),
        )
        .expect("unlock v2 vault");
        let start = Instant::now();
        while !store
            .migrate_to_v2_batch(None, 256)
            .expect("migrate")
            .finalized
        {}
        println!(
            "migrate schema 2 -> 3, {} images: {:.0} ms",
            store.count_images().expect("count"),
            start.elapsed().as_secs_f64() * 1000.0
        );
    }
    journal::FORCE_LOCAL_FILESYSTEM.with(|cell| cell.set(None));
}

#[test]
#[ignore = "release-mode benchmark; run explicitly"]
fn store_bench_open_vault() {
    run_bench(LockMode::Open);
}

#[test]
#[ignore = "release-mode benchmark; run explicitly"]
fn store_bench_password_vault() {
    run_bench(LockMode::MasterPassword);
}
