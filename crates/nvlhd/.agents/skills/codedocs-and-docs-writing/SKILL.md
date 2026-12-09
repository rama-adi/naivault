---
name: codedocs-and-docs-writing
description: Read when writing docs or code docs.
---

# Writing docs and code docs for nvlhd

> *"The worst thing you can have in cinema is an unmotivated camera move."*

Generated docs carry the prose version of an unmotivated camera move: bold on every other
phrase, a "Why X?" section nobody asked, `**Note:**` callouts, "seamlessly", "blazing fast",
and rustdoc that restates the function name. This skill lists those smells and the rules that
replace them, adapted from a guide to UI smells (birep, "LLM UI Smells") for writing.

## 1. The motivated sentence

Each sentence exists to tell the reader one of these things:

- what this is, or what it does,
- when to use it, and when to use something else instead,
- what the caller can observe: return values, errors, panics, durability, locking, cost,
- what can go wrong, and what to do about it.

If a sentence does none of these, cut it. Before you keep a flourish, ask: "Does this help
the reader decide or act?" "It felt thin without it" is not a reason.

## 2. Why models write doc slop

1. **The statistical mean.** With no constraints, a model writes the average README: a
   tagline, "Why X?", a "Features" list of bold-led bullets, Installation, Usage,
   Contributing, License, and an emoji per heading. That shape does not fit every crate.
2. **The flamboyance trap.** A reviewer who skims rewards text that looks complete and
   high-effort, so bold, superlatives and long feature lists win over plain, exact
   statements.
3. **Context leakage.** The model can't separate the instructions it was given from what
   the reader needs. A prompt that says "make it pluggable" turns into "pluggable by
   default!" in the docs. A task on branch `t3/...` turns into "now supports" and "the new
   API".

## 3. The smells

### Smell 1: Eyebrows and heading furniture

- **What it looks like:** `**Note:**`, `**Key insight:**`, `> **TL;DR**`, `**Important:**`
  at the start of paragraphs. `---` rules between every section. Numbered H2s ("1. The Core
  Problem & Design Idea") in a document that isn't a sequence. Titles like
  "(From First Principles)". Every bullet starting with a bold phrase and a colon.
- **Fix:** Let the heading and the first sentence do the work. Use bold only for a term at
  the place it is defined, or for a warning that would cost data if missed. In rustdoc,
  use the standard sections (`# Errors`, `# Panics`, `# Safety`, `# Examples`) and no
  invented callouts.

### Smell 2: Context leakage

- **What it looks like:**
  - Changelog voice in reference docs: "now supports", "the new `Storage` trait", "no
    longer", "previously", "we added", "as of this change".
  - Planning vocabulary: "V1", "V2", "deferred", "phase 2", branch or ticket names,
    "per the design discussion".
  - Instructions repeated back as features: "pluggable by default", "no mocks", "lint-clean",
    "idiomatic".
  - Rustdoc on a public item that explains private internals the caller can't touch:
    `Core`, the allocator's free lists, `pub(crate)` helpers.
  - The story of how the code came to be ("We looked at that, decided it wasn't good
    enough, and started from scratch") in a document that should explain how it works.
- **Fix:** Read each sentence as the person who will use it six months from now. They see
  the current API, not the diff. History goes in commit messages. Internals go in
  the docs of the module that implements them or in `//` comments next to the code, not in
  the docs of a public item.

### Smell 3: Unbacked claims (fake telemetry)

- **What it looks like:** "blazing fast", "production-ready", "battle-tested", "highly
  secure", "zero-cost", "robust", "efficient", "scales to millions". A complexity claim
  without saying what the variable is. A number copied from memory.
- **Fix:** State the measurable fact or say nothing. "4 KiB AES-256-GCM pages, a fresh
  random 12-byte nonce per write" is better than "military-grade encryption". "Seeking reads
  one 256 KiB frame" is better than "fast seeking". Before you write a number, grep for the
  constant (`ZSTD_LEVEL`, `SEEKABLE_FRAME_SIZE`, `STREAM_PAGE_SIZE`). In rustdoc, link the
  constant instead of copying its value, so the docs can't drift from the code.

### Smell 4: The template monoculture

- **What it looks like:** Every doc has the same skeleton whatever its job. A Features list
  of a dozen bullets, each a paragraph long. Tables with two rows. "Overview" sections that
  repeat the title.
- **Fix:** Shape each document around the reader's question (see the docs map in section 4).
  A reference page is organized by item. A guide is organized by task, in the order a
  reader does them. A spec is organized by byte layout.

### Smell 5: Nesting and container inception

- **What it looks like:** Bullets three levels deep. Callouts inside lists inside sections.
  Parentheticals inside parentheticals. Em-dash chains — like this — joining clauses that
  should be separate sentences. A list where the items aren't parallel.
- **Fix:** Write sentences. Use a list only for parallel items the reader will scan or
  compare. Use a table only when each row has the same three or more attributes. Use one
  level of nesting at most. Use a colon, a comma or a full stop instead of an em dash.

### Smell 6: Emoji and symbol decoration

- **What it looks like:** `🚀 Fast`, `✨ Features`, `⚠️ Warning`, ✅/❌ columns, `→` used
  as prose.
- **Fix:** No emoji anywhere: headings, lists, rustdoc, comments, commit messages. Write
  "Yes"/"No" in tables, and put warnings in words in the `# Panics` or `# Errors` section
  where they belong.

### Smell 7: Performative and empty copy

- **What it looks like:**
  - Verbs and adjectives: *seamlessly, leverage, empower, unlock, robust, powerful,
    elegant, simply, just, easily, effortlessly, comprehensive, cutting-edge*.
  - Formulas: "It's not just a container — it's a vault." "Think of it as..." used
    more than once per document.
  - Rustdoc that repeats the signature: `/// Closes the container.` on `fn close`, or
    `/// Returns the name.` on `fn name() -> CodecName`. This is the docs version of a hint
    that repeats its button's label.
  - "This function allows you to..." / "This method is used to...".
  - "Simply call `x()`", which shames the reader when it isn't simple.
- **Fix:** Say what the item does that the name doesn't already say. For `close`, that's
  "marks the superblock clean and returns any I/O error; `Drop` also closes, but ignores
  errors". If the name says everything, say the next useful thing: units, the default,
  the error case, or a better alternative.

### Smell 8: The over-correction

- **What it looks like:** After cutting slop, the text overshoots. Cryptic fragments that
  leave out the error cases. A literary voice ("the page layer, quietly, remembers").
  Rhetorical questions as headings ("Why NVLHD?"). An analogy in every paragraph.
- **Fix:** Plain is not the same as terse. A doc comment for a fallible public function
  still needs its `# Errors`. A guide still needs connecting sentences. Match the register
  to the document: a spec is normative and exact, a guide is second person and practical.

## 4. Rules for nvlhd

### Where each kind of doc goes

The docs live in rustdoc, and nowhere else: there is no `docs/` directory and no
`examples/` directory. The task guide is the public `nvlhd::guide` module (one page per
task in `src/guide/*.rs`). How it works is told twice, at two depths: the public
`guide::architecture`, `guide::format` and `guide::extensions` pages tell the whole story
for readers deciding whether to trust the crate with their data, and the module docs of
the private modules hold the implementation detail for contributors
(`cargo doc --document-private-items` renders them). When a fact changes, update both.
Don't add markdown files for documentation.

| Content | Home | Reader and question | Shape |
| --- | --- | --- | --- |
| One item | `///` on the item | A caller: "what does this do, what can fail?" | Summary line, detail, `# Errors`/`# Panics`, example if the usage isn't obvious |
| What a module is for | `//!` at the top of the module | A caller choosing between the module's items | What the module covers and which item to start from |
| Crate overview | `//!` in `src/lib.rs` | Someone deciding whether to use the crate | What it is, the main types, one example, where the guides are |
| Task guide | A page in `src/guide/` (`nvlhd::guide::*`), listed in order on the `guide` index | A developer doing one task: "how do I...?" | Tasks in the order a developer meets them, each with a doctest that runs |
| How it works | `guide::architecture` | A user deciding whether to trust it: "what am I relying on?" | The problem, then the layers bottom-up, with the reason for each design choice. Public items only |
| Internals | Module docs of the layer it describes, or `//` comments in private code | A contributor: "how does this work inside?" | The implementation detail of that layer: invariants, private types, edge cases |
| On-disk format | `guide::format`, with the detail in the module docs where it is implemented (`format`, `crypto`, `index`). The index DDL is `src/index/schema.sql`, included by the code and the page, never copied | Someone writing a reader or reviewing security | Byte offsets, parameters, DDL, threat model. Normative: "is", "must" |
| Design notes | A `guide` page marked as not implemented (`guide::extensions`), and a pointer in the docs of the code it would change | A future format change | Proposal, constraints, open questions |
| `README.md` | The repository page | Someone browsing the repo | Short: what it is, adding the dependency, and a pointer to `cargo doc --open` |
| End-to-end walkthrough | The "A whole session" doctest at the top of the `guide` index | Someone who learns by running code | One runnable session through the common path |
| Every API together | `tests/kitchen_sink.rs`, one `#[test]` | A contributor: "does it all still work together?" | Runs under `cargo test`, not documentation |

Guide content that sits in a private module isn't rendered in the public docs. Put a guide
on something public (the crate root, a public module, or a public type), or write it as
`//` comments for contributors.

When public API changes, update every place it appears: the item's docs, the module and
crate docs that mention it, the guide section for the task, and the format docs if the
on-disk format or the index schema changes. Search for the old name across `src/`,
`tests/` and `README.md` before you finish.

### Rustdoc

- The crate has `#![warn(missing_docs, missing_debug_implementations)]` and
  `clippy::missing_errors_doc`. Every public item needs a doc. Every public fn returning
  `Result` needs `# Errors` that names the `Error` variants a caller can actually hit and
  when, for example "[`Error::CodecUnavailable`] if the stream's codec isn't registered".
- The first paragraph is the summary that rustdoc shows in module listings. Keep it to one
  sentence.
  - Types: a noun phrase saying what the value is ("How a stream's or metadata blob's bytes
    are compressed before they are encrypted.").
  - Functions: a third-person verb phrase ("Views `id` as an object id (no copy).").
- Link with intra-doc links: ``[`Codec::Zstd`]``, or with a path when the item isn't in
  scope: ``[`Options::codec`](crate::Options::codec)``.
  A broken link is a warning, so check with the `cargo doc` command below.
- State units and limits: KiB vs KB, bytes vs plaintext bytes, "up to 16 slots".
- `pub(crate)` and private items: document invariants and the reasons behind them, not
  restatements. A `//` comment explains *why*, never *what the next line does*. Delete
  commented-out code and comments that describe history ("was X before the refactor").
- Add `# Panics` if it can panic, `# Safety` on every `unsafe fn`, and a `// SAFETY:`
  comment on every `unsafe` block.

### Examples and doctests

- Every Rust block in rustdoc is a doctest. `README.md` is not compiled, so keep Rust
  code out of it. Each block must compile and pass, so hide setup with `# ` lines
  (`# let dir = tempfile::tempdir()?;`). Don't change a block's fence to `ignore` to get past
  a failure.
- Prefer examples that run, on `MemoryStorage` or a `tempfile::tempdir()`, so a doctest
  checks behaviour and not only types: assert what the reader should expect to see. Use
  `no_run` only for examples that must show a real path, as in the crate overview. Use ` ```text `
  for diagrams and shell output.
- Use the real API, `nvlhd::prelude::*`, and `?` with `nvlhd::Result`. Don't use
  `unwrap()` except where a value is proven to exist, and then prefer
  `.expect("written above")`.
- Use example values that read like real use ("photos.nvlhd", `"image/png"`, tag
  `("subject", "landscape")`), not `foo`/`bar`.

### Voice

- The reader is an experienced Rust developer who is new to this crate. Be friendly and
  direct, and keep the wording simple, but don't explain general concepts (transactions,
  fsync, AEAD, builders), and don't walk them through what the code already makes obvious.
- In guides, use second person and the present tense: "Open the container with...".
- In the spec, be normative: "The superblock is 4096 bytes. Slot A is at offset 0."
- In rustdoc, be impersonal and say what the item does.
- Name things the way the code names them. Write `Container::reader()` and `Reader`, not
  "the reader handle thing" or a paraphrase.
- Write "nvlhd" for the crate and `.nvlhd` for the file. Write "NVLHD" only when you mean
  the format by name.

### Making it readable

Plain and accurate are not in tension; most hard-to-read docs are correct sentences
packed too tightly. These patterns made the biggest difference in the guide:

- One idea per sentence, one topic per paragraph. When a paragraph covers a plain copy,
  a rekeyed copy and how seals are stored, make it three paragraphs.
- Lead with the condition or the main point; exceptions after, in their own sentence.
  "Return `false` from [`Storage::supports`] for the others and the container keeps…"
  became "Only [`Part::Main`] is required. If [`Storage::supports`] returns `false` for the
  other parts, nvlhd keeps…".
- Say what happens, with a verb. "Creating with no credentials is
  [`Error::CredentialsRequired`]" became "If you pass no credentials and don't call
  `.unprotected()`, `create` returns [`Error::CredentialsRequired`]."
- Unpack inventories. A sentence listing more than three or four things is a list.
  "Without a credential, someone can see the app id, the flags, the key slots and their
  KDF names, costs, salts…" became a short lead-in and a four-item list, grouped by kind.
  The built-in codecs read better as one line each, with what each one is.
- A matrix is a table. When several methods differ along the same attributes (which
  read checks pages, the seal, the digest), a table with Yes/No cells replaces a paragraph
  of "X and Y check A and B; Z also checks C".
- Prefer the everyday word when it is just as exact: "requested" for "asked", "gaps"
  for "bytes skipped", "returns" for "is".

These are not licence to pad. Splitting a sentence must not add words that carry nothing.

### Checking facts and rewrites

Check each behavioural claim against the function that implements it, not against the
docs next to it. Claims of the form "X, Y and Z all do W" are where docs go wrong: open
each of X, Y and Z. The guide said `read`, `read_into`, `read_encoded` and `verify` all
check the stream's digest; reading `read_sealed` showed only `verify` and an in-order
`StreamReader` do.

When you simplify text, re-read each changed sentence against the original for these
drifts, which are easy to introduce and hard to spot:

- Scope words. "file" vs "container", "any" vs "every", "a `Reader`" vs "a `Reader` of
  a container being written". `Backup::to` refuses any existing file, not only an existing
  container.
- A rule dropped, its exception kept. "nvlhd never relies on unsynced writes, with one
  exception: …" cut down to the exception alone reads as the only rule.
- "Does" turned into "can". If the code always does it, say it does.
- A qualifier that made it true. Keep it; move it to its own sentence if it crowds
  the main one.

### Before you finish

Run these and fix anything they report:

```text
cargo test -p nvlhd --doc
RUSTDOCFLAGS="-D warnings" cargo doc -p nvlhd --no-deps
cargo clippy -p nvlhd --all-targets
```

Then grep your diff for the smell words:

```text
git diff -U0 | grep -nEi 'seamless|leverag|robust|powerful|blazing|simply|just |easily|now supports|\bnew\b|no longer|previously|V[12]\b|—|🚀|✨|⚠'
```

Not every hit is wrong ("a new object" is fine). Look at each one.

Commit docs as `docs(nvlhd): <what the reader can now find>`. Commit a code change and the
docs it needs together, or next to each other in the same branch.

### Scope

Fix the sections your change touches. Leave unrelated prose alone unless you were asked
to clean it up, because a docs diff that rewrites everything can't be reviewed.

## 5. Checklist

| Check | Pass | Red flag |
| :--- | :--- | :--- |
| Motivation | Every sentence tells the reader what it is, when to use it, what they'll see, or what can fail | "It felt thin without it" |
| Eyebrows | Bold only for a defined term or a data-loss warning | `**Note:**` on three paragraphs in a row |
| Claims | Each number traces to a constant or a measurement | "blazing fast", "production-ready" |
| Leakage | Reads correctly to someone who never saw the diff or the prompt | "now", "new", "V2", "pluggable by default" |
| Copy voice | Plain verbs and nouns, in the code's own names | *seamless, leverage, simply, robust* |
| Structure | Prose, with lists for parallel items, one level deep | Bullets three deep, em-dash chains |
| Readability | One idea per sentence, condition first, inventories as lists, matrices as tables | Five clauses joined by semicolons; "is [`Error::X`]" |
| Meaning kept | Every rewritten sentence says what the original said, checked against the code | "file" became "container"; "does" became "can" |
| Rustdoc | Summary line adds information; `# Errors` names variants | `/// Closes the container.` on `close` |
| Examples | Compile, run, and use real-looking values | `ignore` fences, `foo`/`bar`, bare `unwrap()` |
| Symbols | None | ✨ 🚀 ⚠️ ✅ |

## 6. Summary rule

> **If a sentence only exists to show that the writer knew how to write it, delete it.**
>
> Docs that get out of the way. Every sentence motivated.
