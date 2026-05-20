# here are all the highlighted UI issues from the electron rewrite compared to the main swift app:

### [Splash] No app icon / brand mark on the locked splash — **Med**

- **Where:** `src/renderer/src/routes/locked.tsx:58-104` (`LockedSplash`)
- **What's wrong:** Swift's `SplashView.swift:28-37` shows a 64pt `lock.shield.fill` SF Symbol with a blue→cyan gradient above the app name. Port renders only an `h1` and a `<Badge>Locked</Badge>`.
- **Why it hurts:** Loses brand identity; the screen reads like an admin panel, not an app entry point.
- **Fix:** Add a Lucide `<ShieldCheck>` (size-16) above the `<h1>` with `bg-clip-text text-transparent bg-gradient-to-br from-blue-500 to-cyan-400`.

### [Splash] Action cards: no icon, no full-card click target, no chevron — **Med**

- **Where:** `locked.tsx:71-99`
- **What's wrong:** Swift's `actionRow` (`SplashView.swift:118-148`) is a full-row `NavigationLink` with icon + title + detail + trailing `chevron.right`. The port renders a `<Card>` where only a small footer `<Button>` is clickable; no icon and the detail/CTA are in different card slots.
- **Why it hurts:** Tiny click target; loses the visual scan pattern (icon → title → action).
- **Fix:** Wrap the whole `<Card>` in `<NavLink>` (or `Button asChild className="h-auto p-0 w-full"`), add a Lucide icon (`<FolderOpen>`, `<FolderPlus>`) in `<CardHeader>` and a trailing `<ChevronRight>`. Remove the redundant `<CardFooter>` button.

### [Splash] Boot-screen skeleton doesn't match real layout shape — **Low**

- **Where:** `locked.tsx:40-56` (`BootScreen`)
- **What's wrong:** Generic three-line card skeleton bears no resemblance to the two-card action grid that will appear next. Swift just keeps the splash visible with a `ProgressView` overlay.
- **Fix:** Replace with skeletons sized like the real `LockedSplash` (h-8 title, h-4 subtitle, two h-32 card skeletons in a `grid-cols-2`).

### [Splash] LockedFormShell icon size not pinned — **Low**

- **Where:** `locked.tsx:317-320`
- **What's wrong:** `<Icon />` inside a `size-9` box renders at default Lucide size; different icons (Plus vs FolderOpen) end up visually inconsistent.
- **Fix:** `<Icon size={18} />` (or `className="size-4.5"`).

### [Gallery] Action-message toast misuses `Sheet` — **High**

- **Where:** `gallery-view.tsx:468-475`
- **What's wrong:** Uses a slide-up `<Sheet>` with a meaningless static description ("Gallery state has been updated for the loaded page.") as a toast. Swift uses a brief fading capsule (`ImageGalleryView.swift:189-197,652-661`).
- **Why it hurts:** Wrong animation (drawer slide instead of fade), no auto-dismiss, blocks pointer events on the bottom of the screen.
- **Fix:** Install shadcn `Sonner` and call `toast('Copied full-size image')`. Remove the Sheet block.

### [Gallery] Inspector missing seed / steps / dimensions / sampler / CFG scale — **Med**

- **Where:** `gallery-view.tsx:1279-1288,1336-1345` (`MetadataBlock` in `InspectorSheet`)
- **What's wrong:** Inspector shows only `prompt` and `negativePrompt`. Swift `ImagePreviewSheet.swift:107-146` shows prompt, negative prompt, seed, steps, width, height, sampler, CFG scale.
- **Why it hurts:** NovelAI users rely on these to reproduce generations — this is the app's whole point.
- **Fix:** Render the additional fields in a `grid grid-cols-2 gap-2` inside `InspectorSheet`. Verify `NovelAIMetadata` exposes them.

### [Gallery] Inspector assigned/available category sections lack a Separator — **Low**

- **Where:** `gallery-view.tsx:1235-1243`
- **Fix:** Add `<Separator className="my-2" />` between assigned badges and the assignment control.

### [Gallery] Gallery-mode strip thumbnails 64px vs Swift's 100px — **Low**

- **Where:** `gallery-view.tsx:1083` (`size-16`)
- **What's wrong:** Swift uses 100×100 (`GalleryView.swift:331`). 64px loses detail in long strips.
- **Fix:** `size-24` (96px). Adjust strip padding to `p-3`.

### [Gallery] Loading skeleton too small in gallery main image area — **Low**

- **Where:** `gallery-view.tsx:1044-1063`
- **What's wrong:** A 160px `<Skeleton className="size-40" />` floating in a full-height image area looks lost.
- **Fix:** Use `<Skeleton className="aspect-video max-h-[60%] w-full max-w-lg" />` or a centered `<Loader2 className="size-12 animate-spin" />`.

### [Gallery] Caption tags rendered as `Badge` aren't user-selectable — **Low**

- **Where:** `gallery-view.tsx:1322-1333` (`CaptionGroup`)
- **What's wrong:** Swift `TagChip` is `.textSelection(.enabled)` (`ImageInspectorView.swift:205-216`); user-copy of tag text is a common NovelAI workflow.
- **Fix:** Add `select-text` (Tailwind) to badge text or render badges as `<span>` instead of `<div>`.

### [Gallery] `GalleryEmpty` is a redundant wrapper over `Empty` — **Low**

- **Where:** `gallery-view.tsx:1115-1138`
- **What's wrong:** Thin pass-through over already-imported shadcn `Empty` primitives.
- **Fix:** Inline at the 5 callsites; delete `GalleryEmpty`. `gallery.tsx:51-61` already does this correctly.

### [Gallery] `InspectorSection` is an ad-hoc grouping component — **Low**

- **Where:** `gallery-view.tsx:1296-1309`
- **Fix:** Replace with shadcn `Card` / `CardHeader` / `CardTitle` / `CardContent` to match Swift's `GroupBox` weight.

### [Categories] Status feedback uses a static `Badge`, no live region — **Med**

- **Where:** `categories.tsx:118-121`
- **What's wrong:** Both success and error states are unannounced `<Badge>`s with no icon differentiation. Swift's `CategoriesView.swift:127-141` uses a status card with info/warning icon swap.
- **Fix:** Use shadcn `<Alert>` (`default` / `destructive`) with `<CheckCircle2Icon>` / `<AlertCircleIcon>`. Wrap in `role="status" aria-live="polite"`. Auto-clear after 3s.

### [Categories] Row-level Delete button is full destructive `size="sm"`, too loud in long lists — **Low**

- **Where:** `categories.tsx:151-160`
- **What's wrong:** Swift uses a borderless trash icon (`CategoriesView.swift:178-184`).
- **Fix:** `<Button variant="ghost" size="icon">` with `<Trash2Icon className="text-muted-foreground">`; reveal destructive color on `group-hover`.

### [Categories] Missing `imageCount` renders nothing — causes layout shift — **Low**

- **Where:** `categories.tsx:148-150`
- **Fix:** Render `<Skeleton className="h-5 w-16">` while undefined; `Badge variant="outline">0 images` for zero.

### [Tags] Tag rows are raw `<button>` instead of `SidebarMenuButton` — **Med**

- **Where:** `tags.tsx:151-166`
- **What's wrong:** Hand-rolled focus/selection classes; shadcn `sidebar.tsx` already provides `SidebarMenuButton`/`SidebarMenuItem` with correct semantics, focus ring, and design-token coloring.
- **Fix:** Refactor to `<SidebarMenuButton isActive={tagKey(tag) === selectedTagKey} asChild>`.

### [Tags] Loading state is a single 160px skeleton blob — **Low**

- **Where:** `tags.tsx:132-133`
- **Fix:** `Array.from({length: 6}).map(...)` of `<Skeleton className="h-8 rounded-md" />`, matching the real row height.

### [Tags] Search input icon positioning brittle — **Low**

- **Where:** `tags.tsx:113-120`
- **What's wrong:** `relative` wrapper has no width constraint; gallery-view's pattern at `gallery-view.tsx:546-549` is the correct model.
- **Fix:** Add `w-full min-w-0` to the wrapper and align with the gallery search composition.

### [Tags] Tag detail header missing per-tag count with unfiltered total — **Low**

- **Where:** `tags.tsx:178-198`
- **What's wrong:** Swift's `TagDetailView.header` (`TagsView.swift:464-486`) shows "N images" or "N of M images" when filters are active.
- **Fix:** Pass `totalTagCount={selectedTag?.imageCount}` to `GalleryView` and surface it as a `Badge variant="secondary"` next to the title.

### [Tags] Sidebar toggle visually inconsistent between hide/show states — **Med**

- **Where:** `tags.tsx:104-109` (icon-only ghost) vs `172-177` (text button "Tags")
- **Fix:** Unify into one always-visible page-toolbar `<Tooltip>`-wrapped icon button; remove the inline "show sidebar" button.

### [Bulk] Status banner visually identical for success and error — **Med**

- **Where:** `bulk-ingest.tsx:255-259`
- **What's wrong:** All feedback collapsed into one neutral muted `div`; no semantic role, no dismiss.
- **Fix:** Split into `{ text, kind }`; render errors with `Badge variant="destructive"` + `XCircleIcon`, successes with `CheckCircle2Icon`. Add `role="status"` / `role="alert"`.

### [Bulk] Category chips are raw `<button>/<Badge>` with `rounded-4xl` — **Med**

- **Where:** `bulk-ingest.tsx:289-300`
- **What's wrong:** Custom focus ring CSS that duplicates shadcn `Toggle`. PORT_DOCS explicitly says use the shadcn set first. `rounded-4xl` isn't a standard token.
- **Fix:** `<ToggleGroup type="multiple">` with `<ToggleGroupItem variant="outline" size="sm">` per category.

### [Bulk] Progress bar lacks filename and percentage — **Med**

- **Where:** `bulk-ingest.tsx:348-354`
- **What's wrong:** Shows only "X of Y imported"; no current filename, no percent, no ETA. For 50–500-file batches users can't tell if a single huge file is stuck.
- **Fix:** Track `currentFile` state inside the loop; render a truncated `Processing: {currentFile}` line and an inline `({Math.round(pct)}%)`.

### [Bulk] No "Select All / Clear" header for categories — **Low**

- **Where:** `bulk-ingest.tsx:270-287`
- **Fix:** Move both into a `flex justify-between` row inside `CardHeader` with `Button variant="ghost" size="sm"`. Add a `<Badge variant="secondary">{selected}/{total} selected</Badge>` count next to `CardTitle` to mirror `BulkIngestView.swift:140-143`.

### [Bulk] No category selection count anywhere — **Low**

- **Where:** `bulk-ingest.tsx:261-304`
- **Fix:** Same fix as above — `Badge` with "{n}/{total} selected" in the category card header.

### [Bulk] No upload folder path display in active state — **Med**

- **Where:** `bulk-ingest.tsx:309-313`
- **What's wrong:** `CardDescription` shows `folder.uploadPath` but it isn't selectable (Swift makes it `.textSelection(.enabled)`).
- **Fix:** Wrap in `<span className="select-all font-mono text-xs break-all">` and add a small copy-to-clipboard `Button size="icon"`.

### [Bulk] `BulkLoading` skeleton has no live region — **Low**

- **Where:** `bulk-ingest.tsx:553-561`
- **Fix:** Add `role="status" aria-live="polite"` to the wrapper; include an `sr-only` "Creating temporary upload folder…" text node.

### [Shell] Settings is in `SidebarFooter`, outside the section hierarchy — **Med**

- **Where:** `shell.tsx:125-133`
- **What's wrong:** Swift `HomeView.swift:39-43` has Settings as an unlabelled `Section`. Port footer placement makes it feel like a global SaaS-style account menu, wrong mental model.
- **Fix:** Move into a new `SidebarGroup` inside `SidebarContent` after Categories. Keep the vault path in the footer as chrome metadata.

### [Shell] Active route detection breaks on category sub-routes — **Med**

- **Where:** `shell.tsx:163-165`
- **What's wrong:** Manual `pathname === to` defeats `NavLink`'s native `aria-current` and won't highlight `/categories` when at `/categories/:id`.
- **Fix:** Remove the manual check; let `NavLink` drive `data-active`. Pass `end={to !== '/categories'}` so parent stays active for sub-routes.

### [Shell] No macOS drag region or traffic-light integration — **Med**

- **Where:** `shell.tsx:137-144`, `main.css` (no `-webkit-app-region` anywhere)
- **What's wrong:** Window can't be dragged from the toolbar; either dupes Chromium chrome or floats frameless with no drag target.
- **Fix:** Add `-webkit-app-region: drag` on the `<header>` with `no-drag` on its children. Set `titleBarStyle: 'hiddenInset'` in `BrowserWindow` options.

### [Shell] `base.css` dark-mode vars conflict with shadcn token system — **Med**

- **Where:** `src/renderer/src/assets/base.css:1-67`
- **What's wrong:** Hardcodes `--color-background` to Electron-Vite dark colors; collides with shadcn's `--background` mapping; there's also no `prefers-color-scheme` toggle so the app is stuck in light mode regardless of OS setting.
- **Fix:** Strip color vars from `base.css` (keep typography only). Wire a `prefers-color-scheme: dark` listener (or `nativeTheme.updated`) that toggles `document.documentElement.classList.toggle('dark', …)`.

### [Settings] Header icon missing — **Low**

- **Where:** `settings.tsx:40-45`
- **What's wrong:** Swift `VaultSettingsView.swift:17-24` anchors the page with a 48pt blue `gearshape.fill`.
- **Fix:** Add `<SettingsIcon className="size-8 text-primary" />` next to the `<h1>`.

### [Settings] Status badge loses green/locked color semantics — **Low**

- **Where:** `settings.tsx:96-113`
- **What's wrong:** Generic `Badge variant="secondary">Unlocked</Badge>` looks identical to dev placeholder badges; Swift uses a green `Circle`.
- **Fix:** Use a dot pattern: `<span className="flex items-center gap-1.5"><span className="size-2 rounded-full bg-green-500" /><span>Unlocked</span></span>`.

### [Settings] `SettingsRow` puts `<dt>/<dd>` outside a `<dl>` — **Low**

- **Where:** `settings.tsx:96-113`
- **What's wrong:** Invalid HTML; breaks AT semantics. Shadcn `Table` or the existing `Field`/`FieldLabel`/`FieldContent` covers this without an ad-hoc component.
- **Fix:** Wrap in `<dl>`, or replace with `Field`+`FieldLabel`+`FieldContent`. Delete `SettingsRow`.

### [Shell] Sidebar header shows static "NaiVault", no active vault identity — **Low**

- **Where:** `shell.tsx:58-68`
- **Fix:** Render `vaultName(session?.vaultPath)` as a subtitle line under the app name inside `SidebarMenuButton`.

---

# here are all the highlighted UX issues from the electron rewrite compared to the main swift app:

### [Splash] Welcome screen entirely missing — **High**

- **Where:** App entry; `App.tsx`, no welcome route
- **What's wrong:** Swift `WelcomeSheetView` is gated by `@AppStorage("hasSeenWelcomeToNaiVault")` (`SplashView.swift:12-95`) and presents four feature callouts on first launch. Port has no equivalent.
- **Why it hurts:** First-time users land on a bare locked splash, never seeing what makes the app valuable.
- **Fix:** Add a `hasSeenWelcome` flag (`localStorage` or IPC). On first `status === 'locked'`, open a shadcn `<Dialog>` mirroring the four feature items inside `<DialogContent>` with a "Continue" button.

### [Splash] Default lock mode is `password` on Create — should be `open` — **High**

- **Where:** `locked.tsx:111`
- **What's wrong:** Swift `VaultStore.swift:11` defaults to `.open`. Port forces a beginner to either fill an unwanted password or actively switch modes.
- **Fix:** Change `lockMode: 'password'` → `lockMode: 'open'`.

### [Splash] Default lock mode is `password` on Open — should be `open` — **High**

- **Where:** `locked.tsx:208`
- **What's wrong:** Swift `UnlockVaultView.onAppear` resets to `.open` (`UnlockVaultView.swift:146-148`). Port forces users with open vaults to manually switch mode every time.
- **Fix:** Same — change to `lockMode: 'open'`.

### [Splash] "Locked" badge before app name is confusing — **Low**

- **Where:** `locked.tsx:63`
- **What's wrong:** Reads as a security warning before the user even understands the app.
- **Fix:** Remove the badge; subtitle text already covers it.

### [Splash] File selection has no explicit confirmation — **Low**

- **Where:** `locked.tsx:252-261`
- **What's wrong:** Swift sets `statusMessage = "Selected vault file: …"` and shows filename+path separately (`UnlockVaultView.swift:39-52`). Port just silently updates the truncated path input.
- **Fix:** After `selectOpenVaultPath()`, set a transient `<FieldDescription>Selected: {filename}</FieldDescription>`.

### [Gallery] Gallery-mode arrow navigation breaks when container loses focus — **High**

- **Where:** `gallery-view.tsx:333-358` (handler), `:362-367` (section)
- **What's wrong:** Handler is on the `<section>` with `tabIndex={0}` but focus isn't programmatically returned. Click anywhere outside → arrow keys go dead with no indicator.
- **Fix:** `useEffect` that focuses the section ref when `mode === 'gallery'`. Add a visible `focus-visible:ring`.

### [Grid] No arrow / Enter / Escape keyboard navigation in the thumbnail grid — **High**

- **Where:** `gallery-view.tsx:333-358,867-975`
- **What's wrong:** Swift's `NSCollectionView` gives this for free. Port handles only Cmd+A / Cmd+Backspace; no `ArrowUp/Down/Left/Right`, no `Enter` to open inspector or switch to gallery, no `Escape` to clear selection.
- **Why it hurts:** Significant productivity regression for keyboard users.
- **Fix:** In `handleKeyDown`, compute `currentIndex ± columnCount` (already tracked) for arrows; `Enter` opens inspector; `Escape` calls `setSelectedIds(new Set())`.

### [Grid] Cmd+A selects from all loaded `items` not filtered `visibleItems` — **Med**

- **Where:** `gallery-view.tsx:335-339`
- **What's wrong:** After filtering to 10 items, Cmd+A may silently select 300 invisible items; Cmd+Delete then deletes them all.
- **Fix:** Use `visibleItems.map(...)`.

### [Gallery] Multi-select Copy only copies the primary image — **Med**

- **Where:** `gallery-view.tsx:291-300` (`copySelection`)
- **What's wrong:** Swift loops all selected (`ThumbnailGridView.swift:261-264`). Port copies only one but the menu label still says "Copy full-size image" generically.
- **Fix:** Loop `[...selectedIds]` and call `copyFullImage` for each, or relabel the action to "Copy primary image".

### [Gallery] Inspector doesn't stay open / update on selection change — **Med**

- **Where:** `gallery-view.tsx:1140,476-486`
- **What's wrong:** Swift's `.inspector(isPresented:)` is a persistent sidebar that updates live. Port's `Sheet` closes after each interaction; users must re-open after each new selection. Effect at `:1162-1185` also flashes a "loading" state on every selection change.
- **Fix:** Keep `inspectorOpen` persistent across selection changes; use `ResizablePanelGroup` (or a sticky right column) instead of `Sheet`. Show an in-sheet loading indicator rather than clearing content.

### [Gallery] Inspector category assignment is a two-step Select + confirm — **Med**

- **Where:** `gallery-view.tsx:1244-1269`
- **What's wrong:** Swift renders one tap-to-assign `Button` per unassigned category with per-button `ProgressView` (`ImageInspectorView.swift:116-163`). Port forces a `Select` then a separate `Button`.
- **Fix:** List unassigned categories as ghost buttons; replace the icon with `<Loader2 className="animate-spin">` while `assigningCategoryId === category.id`.

### [Gallery] No prefetch of adjacent full-size images — **Med**

- **Where:** `gallery-view.tsx:207-235`
- **What's wrong:** Swift prefetches ±2 around current selection (`ImageGalleryView.swift:516-541`). Port shows a loading skeleton on every arrow press.
- **Fix:** After loading the primary, fire background `loadFullImage` for ±2 neighbors; cache in a `useRef` map keyed by `imageId`.

### [Gallery] Strip renders all items (no virtualization or window cap) — **High**

- **Where:** `gallery-view.tsx:1075-1097`
- **What's wrong:** Swift caps the strip at `maxThumbnailButtons = 220` with a sliding window (`GalleryView.swift:15,341-356`). Port mounts every loaded item; large vaults will mount 1000+ DOM nodes. PORT_DOCS explicitly requires `@tanstack/react-virtual` virtualization.
- **Fix:** Slice items to a 220-wide window centered on `currentIndex`, or apply `useVirtualizer({ horizontal: true })`.

### [Gallery] No "Clear all" in category filter menu — **Low**

- **Where:** `gallery-view.tsx:742-783`
- **What's wrong:** Swift has a "Clear Selected Categories" item (`GalleryFilterMenu.swift:42-45`).
- **Fix:** Add a `DropdownMenuSeparator` + `DropdownMenuItem` "Clear all" gated by `selectedIds.length > 0`.

### [Categories] No in-progress indicator while add/delete is in flight — **Med**

- **Where:** `categories.tsx:135-164`
- **What's wrong:** Row button just disables; no per-row skeleton, no spinner, the text still reads "Delete". Swift shows `ProgressView` + "Processing…" (`CategoriesView.swift:65-73`).
- **Fix:** Change row button to show `<Loader2 className="animate-spin" />` while busy; consider replacing the row content with a skeleton during pending state.

### [Categories] Delete dialog title and message lack name + finality — **Med**

- **Where:** `categories.tsx:169-171`
- **What's wrong:** Generic "Delete category?"; Swift echoes the title and adds "This action cannot be undone."
- **Fix:** `DialogTitle="Delete "{categoryToDelete?.title}"?"` and append "This action cannot be undone." to the description.

### [Tags] Resync button buried in sidebar — unreachable when sidebar hidden — **High**

- **Where:** `tags.tsx:122-131` and `96-109,172-177`
- **What's wrong:** Swift places Resync as a `ToolbarItem(.primaryAction)` always visible (`TagsView.swift:123-136`). In port, collapsing the sidebar removes Resync entirely.
- **Fix:** Hoist Resync (and sidebar toggle) into a persistent page-level toolbar row that always renders regardless of sidebar state.

### [Tags] Auto-select-first runs every render, not as a side-effect after data refresh — **Med**

- **Where:** `tags.tsx:77-78`
- **What's wrong:** `selectedTagKey` is never reset on resync — stale key after `loadTags()` may silently match a different tag with a same composite key.
- **Fix:** `useEffect` after load: if `selectedTagKey` not in new tags, set to `tags[0]`'s key. Mirrors `ensureValidSelection()` in `TagsView.swift:233-239`.

### [Tags] CSS grid degrades badly between 768–1024px — **Med**

- **Where:** `tags.tsx:96` (`grid-cols-1 lg:grid-cols-[…]`)
- **What's wrong:** Below `lg`, sidebar and detail stack vertically full-width, both visible. User must scroll past the tag list to see the gallery.
- **Fix:** Always use 2-col grid with `minmax(16rem,20rem)_minmax(0,1fr)` from `md` upward; rely on `sidebarOpen` state to collapse to one column on narrow windows.

### [Tags] Gallery-mode strip not virtualized — **High** (shared with Gallery finding above; applies wherever GalleryView is rendered)

- **Where:** `gallery-view.tsx:1075-1097`
- **Fix:** Same — virtualize horizontally with `useVirtualizer`.

### [Tags] Thumbnail aggregation has 20-page hard cap — silently truncates large vaults — **High**

- **Where:** `tags.tsx:206-223`
- **What's wrong:** `for (let index = 0; index < 20; index += 1)` → max 4000 thumbnails. Vaults >4000 images get wrong tag counts and missing tag images with no warning.
- **Fix:** Move tag aggregation to main process / native query; or break on `page.items.length < page.limit` and surface a warning banner when the cap is hit.

### [Bulk] Missing intro / start screen — folder auto-created on mount — **High**

- **Where:** `bulk-ingest.tsx:86-89,356`
- **What's wrong:** Swift gates the entire view behind `model.hasStarted` (`BulkIngestView.swift:14-60`); user clicks "Start" before any filesystem side-effect. Port silently creates a temp folder + opens Finder just for navigating to the route.
- **Why it hurts:** Accidental side-effect on navigation; no consent or how-it-works explanation for first-time users.
- **Fix:** Add `phase: 'intro' | 'active'` state. Render a pre-flight `Card` with the workflow steps and a "Start Bulk Ingest" button before calling `createFolder`.

### [Bulk] Folder creation error is not retryable — **High**

- **Where:** `bulk-ingest.tsx:255-259`
- **What's wrong:** `status === 'error'` shows a faint muted div with no retry; Scan button stays disabled forever.
- **Fix:** Render an `Empty` state with an error icon and a "Retry" `Button` that calls `createFolder()` again.

### [Bulk] No drag-and-drop onto the empty state — **High**

- **Where:** `bulk-ingest.tsx:563-589` (`BulkEmpty`) — no `dragover/drop` handlers anywhere
- **What's wrong:** Users instinctively drag onto Electron windows. Nothing happens. They must open Finder separately, copy files, switch back, click Scan.
- **Fix:** Add a dashed drop zone to `BulkEmpty`. On `drop`, collect `event.dataTransfer.files`, copy into `folder.folderPath` via a new IPC, then auto-call `scanFolder()`.

### [Bulk] Checkbox column is permanently disabled (no per-row exclusion) — **Med**

- **Where:** `bulk-ingest.tsx:388-421` (column header: "Valid")
- **What's wrong:** Disabled checkboxes imply "future action blocked", not "read-only metadata status". Users can't deselect specific valid rows.
- **Fix:** Rename "Valid" column to "Import"; enable the checkbox for `canImport` rows wired to an `excludedPaths` set; keep checked+disabled for `!canImport` with a helpful `aria-label`.

### [Bulk] Single-file "Import PNG" mixed onto the Bulk Ingest page — **Med**

- **Where:** `bulk-ingest.tsx:227-233`
- **What's wrong:** Scope confusion — page title says "Bulk Ingest" but first button is single-file. Single-file import also bypasses the categories the user already configured.
- **Fix:** Remove from this page (single-file lives on the main gallery toolbar already). If kept, demote to `variant="link"`/ghost below the category card with a note, and have it use the selected categories.

### [Settings] Lock card description uses internal jargon ("renderer state") — **Low**

- **Where:** `settings.tsx:63-64`
- **Fix:** "Locks the vault and returns to the splash screen. All loaded images and categories will be cleared."

### [Settings] Toolbar shows raw absolute path; no tooltip when truncated — **Low**

- **Where:** `shell.tsx:140-143`
- **Fix:** Show `vaultName(session?.vaultPath)` as visible label; wrap in `<Tooltip>` with the full path as content.

---

# here are all the highlighted Usability issues from the electron rewrite compared to the main swift app:

### [Splash] Lock-mode picker is two `aria-pressed` buttons; should be `ToggleGroup` — **Med**

- **Where:** `locked.tsx:347-369` (`LockModeFields`)
- **What's wrong:** `aria-pressed` on standalone buttons is wrong semantic for mutually exclusive choice. Each button is independently tab-stopped. Swift uses a segmented `Picker`.
- **Fix:** `<ToggleGroup type="single" value={lockMode}>` with two `ToggleGroupItem`s. Run `pnpm dlx shadcn@latest add toggle-group` first.

### [Splash] No password strength indicator on Create — **Med**

- **Where:** `locked.tsx:333-386`
- **What's wrong:** Swift renders a 3-segment colored strength bar + label (`CreateVaultView.swift:60-73,129-149`).
- **Fix:** In `LockModeFields`, derive `passwordStrength` from `password.length`; render three `<div className="h-1 rounded-full flex-1">` bars with `bg-red-500/orange-500/green-500` and a `<FieldDescription>` label. Only show on create.

### [Splash] `autoComplete` is wrong on Create password field — **Med**

- **Where:** `locked.tsx:374-382`
- **What's wrong:** Both Create and Open use `current-password`. Create should be `new-password` so password managers offer to generate/save.
- **Fix:** Pass an `autoComplete` prop through `LockModeFields`; use `new-password` for Create, `current-password` for Open.

### [Splash] No spinner in submit button during busy state — **Med**

- **Where:** `locked.tsx:195,293`
- **What's wrong:** Text changes to "Opening..." / "Creating..." but no spinner, no `aria-busy`. Swift swaps in `ProgressView()` (`UnlockVaultView.swift:112-117`).
- **Fix:** Add `<Loader2 className="animate-spin">` before button text when `busy`. Add `aria-busy={busy}` to the form.

### [Splash] No hint text below lock mode picker — **Med**

- **Where:** `locked.tsx:347-369`
- **What's wrong:** Swift shows "No password is required to open this vault." vs "A master password will be required each time you unlock it." (`CreateVaultView.swift:46-54`).
- **Fix:** Add a `<FieldDescription>` below the toggle group, conditional on `lockMode`.

### [Splash] Open path input missing `required`; silent fallback to default — **Low**

- **Where:** `locked.tsx:259`
- **Fix:** Add `required`; or show the effective path in a `<FieldDescription>` so users always see what they're opening.

### [Gallery] Right-click doesn't auto-select the tile under the cursor — **Med**

- **Where:** `gallery-view.tsx:928,699-703`
- **What's wrong:** Swift `prepareSelectionForContextMenu(at:)` (`ThumbnailGridView.swift:279-290`) selects the tile before showing the menu. Port shows "0 selected" with everything disabled unless the user left-clicked first.
- **Fix:** Add `onContextMenu` on `ThumbnailTile` that selects the tile synchronously before the menu opens.

### [Gallery] Multi-image delete has no confirmation — **Med**

- **Where:** `gallery-view.tsx:273-289`
- **What's wrong:** Swift deletion is undoable on macOS via native chain. Electron has no undo. Cmd+A → Cmd+Backspace silently wipes the entire vault page.
- **Fix:** For `selectedIds.size > 1`, show a shadcn `AlertDialog`: "Delete N images? This cannot be undone." Single-image stays immediate.

### [Gallery] Inspector toolbar button disabled with no tooltip — **Low**

- **Where:** `gallery-view.tsx:572`
- **What's wrong:** Greyed-out button gives no explanation why.
- **Fix:** Wrap in `<Tooltip>` (with `<span>` wrapper trick used at `:577` for disabled-button tooltips): "Select an image to inspect".

### [Gallery] Manual "Load more" button instead of infinite scroll — **Med**

- **Where:** `gallery-view.tsx:453-466`
- **What's wrong:** Swift progressively renders without an interruption (`ImageGalleryView.swift:353-388`). Port forces a click at every page boundary.
- **Fix:** `IntersectionObserver` on a sentinel at the bottom; auto-call `loadPage(nextOffset)` when it intersects. Keep the button as a fallback.

### [Gallery] No fast-metadata-path toggle exposed — **Low**

- **Where:** missing; Swift `ImageGalleryView.swift:72-76`
- **Fix:** Add an advanced setting (gallery filter menu or vault settings) for `prefersFastMetadataPath`.

### [Categories] Focus not restored to input after add — **Med**

- **Where:** `categories.tsx:48-64`
- **What's wrong:** Swift's `TextField.onSubmit` keeps focus natively. Port clears the input but loses focus, breaking the type/Enter/type batch flow.
- **Fix:** `useRef<HTMLInputElement>` on the input; call `inputRef.current?.focus()` after `setTitle('')`.

### [Categories] `FieldDescription` "Titles are trimmed before saving" is noise — **Low**

- **Where:** `categories.tsx:113`
- **Fix:** Remove or replace with "Press Enter to add quickly."

### [Categories] Simultaneous success + error badges with no precedence — **Low**

- **Where:** `categories.tsx:118-121`
- **Fix:** Single status slot; error supersedes success; auto-dismiss successes (use the `showActionMessage` pattern from `gallery-view.tsx:144-147`).

### [Tags] Icon-only sidebar toggle and Resync have no tooltips — **Low**

- **Where:** `tags.tsx:104-131`
- **Fix:** Wrap both in `<Tooltip>` with the Swift `.help()` strings ("Hide tag list", "Reload tags from vault").

### [Tags] Empty state doesn't distinguish "vault has no tags" from "no search matches" — **Med**

- **Where:** `tags.tsx:134-144`
- **What's wrong:** Single generic empty for both states; description "No caption tag matches this search" appears even when no search is active.
- **Fix:** Branch on `!search.trim()`: "No tags yet" / "Tags will appear here as you add images." with `TagsIcon` vs "No tags found" / "Try a different search term." with `SearchIcon` (mirrors `TagsView.swift:142-151`).

### [Bulk] No cancel / abort during ingest — **High**

- **Where:** `bulk-ingest.tsx:167-206`
- **What's wrong:** The `for` loop is uninterruptible. If the user closes the window or an IPC hangs, partial state is orphaned and `status` is stuck on `'ingesting'`.
- **Fix:** Add an `AbortController`, check `signal.aborted` each iteration, expose a Cancel button next to the progress bar. Wrap in `try/finally` so `cleanupBulkIngestFolder` runs even on throw.

### [Bulk] Cleanup trash button has no confirmation or visible label — **High**

- **Where:** `bulk-ingest.tsx:335-340`
- **What's wrong:** Icon-only ghost button adjacent to "Scan" / "Ingest valid"; clicking deletes and recreates the temp folder, wiping all staged files silently.
- **Fix:** Make it a labelled outline button ("Reset folder"); gate with an `AlertDialog`: "This deletes all files in the temp folder. Unsaved images will be lost."

### [Bulk] Ingest runs without confirmation — **Med**

- **Where:** `bulk-ingest.tsx:329-332`
- **What's wrong:** Port adds folder-cleanup-after-ingest that Swift doesn't have; combined with no undo this is irreversible.
- **Fix:** Confirm via `AlertDialog`: "Import N images, assign X categories, and delete the temp folder?"

### [Bulk] No scanning spinner — empty state shown during active scan — **Med**

- **Where:** `bulk-ingest.tsx:357-360`
- **What's wrong:** While `status === 'scanning'` with 0 rows, `BulkEmpty` appears as if scan completed empty.
- **Fix:** `{status === 'scanning' && rows.length === 0 && <BulkLoading />}`.

### [Bulk] Long prompts truncate with no tooltip — **Low**

- **Where:** `bulk-ingest.tsx:411-415`
- **What's wrong:** Swift uses `.help(prompt)` (`BulkIngestView.swift:199`).
- **Fix:** Wrap the `<p>` in `<Tooltip><TooltipTrigger asChild>…</TooltipTrigger><TooltipContent>{prompt}</TooltipContent></Tooltip>`.

### [Bulk] `eslint-disable react-hooks/set-state-in-effect` masks an architectural smell — **Med**

- **Where:** `bulk-ingest.tsx:1`
- **What's wrong:** Cleanup `useEffect` (`:90`) calls `cleanupFolder` which calls `createFolder` which sets state — double-invocation risk in Strict Mode.
- **Fix:** Unmount cleanup should call only the IPC `cleanupBulkIngestFolder`, no `createFolder` chain. Move state resets into the post-ingest path. Remove the disable comment.

### [Shell] Lock dialog has no Cancel / DialogClose button — **High**

- **Where:** `settings.tsx:74-88`
- **What's wrong:** Only a destructive primary; users rely on Escape/overlay click.
- **Fix:** Use `<DialogFooter>` with `<DialogClose asChild><Button variant="outline">Cancel</Button></DialogClose>` plus the destructive confirm.

### [Shell] No quick-lock affordance from the sidebar — **High**

- **Where:** `shell.tsx:125-133`
- **What's wrong:** Locking requires Settings → Lock button → Dialog → confirm. Swift surfaces Lock directly on the Settings card always visible.
- **Fix:** Add a `LockIcon` `Button variant="ghost"` in `SidebarFooter` (or page toolbar) that triggers the same confirmation Dialog.

### [Shell] Global `user-select: none` blocks text copy in Settings — **Med**

- **Where:** `main.css:133-134`
- **What's wrong:** Users can't copy the vault path from Settings; Swift makes those texts selectable.
- **Fix:** Remove the global rule; add `select-none` only to grid thumbnails and icon chrome where selection would be disruptive.

### [Shell] `SidebarTrigger` has no `aria-label` — **Med**

- **Where:** `shell.tsx:139`
- **Fix:** `<SidebarTrigger aria-label="Toggle sidebar" />`.

### [Shell] Duplicate `aria-label="Loading categories"` on stacked skeletons — **Low**

- **Where:** `shell.tsx:88-91`
- **Fix:** Wrap the pair in `<div role="status" aria-label="Loading categories">` and strip from the children.

### [Shell] Cmd+B sidebar shortcut undocumented — **Low**

- **Where:** `sidebar.tsx:27,91-100`
- **Fix:** Wrap `SidebarTrigger` in `<Tooltip>` showing "Toggle sidebar ⌘B".

### [Settings] CardDescription "main-process session metadata" is jargon — **Low**

- **Where:** `settings.tsx:50`
- **Fix:** Replace with "Active vault session details."

---

# here are all the highlighted Usability Improvements that can be done to elevate this app even further:

### [Gallery] Active filter badges should be individually dismissible — **Low**

- **Where:** `gallery-view.tsx:786-813`
- **Why it elevates:** Lets users peel off filters one at a time without opening the filter menu — better than Swift's single "Reset Filters" button.
- **How:** Render each badge with an inline Lucide `<XIcon>` button; clicking removes that one filter (sort reset, category remove, etc.).

### [Categories] Always render a count badge with skeleton when pending — **Low**

- **Where:** `categories.tsx:148-150`
- **Why:** Eliminates the layout-shift currently caused by conditionally rendering the count; predictably indicates loading state.
- **How:** `imageCount === undefined ? <Skeleton h-5 w-16> : <Badge variant="outline">{count} images`.

### [Tags] Show selected tag's total image count next to the name — **Low**

- **Where:** `tags.tsx:178-198`
- **Why:** Lets users see "you have 23 images tagged X" alongside the filtered count — better than Swift's filtered-only count.
- **How:** Pass `totalTagCount` prop or render a `Badge variant="secondary">{count} images` in the toolbar.

### [Bulk] Faster `dataUrl` chunked base64 conversion — **Low**

- **Where:** `bulk-ingest.tsx:591-595`
- **Why:** Current `for...of` over `Uint8Array` allocates a new string per byte and forces V8 string rope flattening; measurable jank on 500-row scans.
- **How:**
  ```ts
  function dataUrl(bytes: Uint8Array, mimeType: string) {
    const CHUNK = 8192
    let binary = ''
    for (let i = 0; i < bytes.length; i += CHUNK) {
      binary += String.fromCharCode(...bytes.subarray(i, i + CHUNK))
    }
    return `data:${mimeType};base64,${window.btoa(binary)}`
  }
  ```

### [Shell] OS dark-mode integration — **Med**

- **Where:** `base.css`, `main.css`, `main.tsx`
- **Why:** Swift gets dark mode for free from the system; the port is stuck in light mode regardless of OS setting because `.dark` class is never toggled.
- **How:** Listen to `prefers-color-scheme: dark` and `nativeTheme.updated`; toggle `document.documentElement.classList.toggle('dark', shouldBeDark)`.

### [Shell] Vault identity in sidebar header — **Low**

- **Where:** `shell.tsx:58-68`
- **Why:** Multi-vault users get instant confirmation of which vault is active.
- **How:** Render `vaultName(session?.vaultPath)` as a subtitle inside the existing `SidebarMenuButton`.

### [Shell] Page-level toolbar consolidation on Tags — **Low**

- **Where:** `tags.tsx:96-201`
- **Why:** Audit recommended above for T-2/T-9 ends with a clean page-level toolbar (Resync, sidebar toggle, mode picker, filters) consistent with Swift's `.toolbar` semantics.
- **How:** Once Resync and sidebar toggle are hoisted, also move the gallery mode picker + Inspector trigger up into the same row to match Swift's layout.

### [Bulk] "Press Enter to add quickly" hint — **Low**

- **Where:** `categories.tsx:113` (and similar input contexts)
- **Why:** Replaces low-value disclaimer copy with a discoverability cue.

### [Bulk] Inline filename + ETA inside progress UI — **Low**

- **Where:** `bulk-ingest.tsx:348-354`
- **Why:** Already listed as Med above for parity; further elevation is to add a simple ETA from rolling average of per-item duration.

### [Shell] Surface global keyboard shortcuts in a help panel — **Low**

- **Where:** new, e.g. `?` opens a shadcn `Dialog` listing shortcuts
- **Why:** Currently `Cmd+B`, `Cmd+A`, `Cmd+Backspace`, future arrow keys are all undocumented in UI. A shortcut cheatsheet elevates power-user productivity.
- **How:** Add a global `keydown` listener for `?` (or `Cmd+/`) that opens a Dialog rendering a `Table` of shortcut chords.

### [Inspector] Persistent right-sidebar inspector via `ResizablePanelGroup` — **Med**

- **Where:** `gallery-view.tsx:1140`
- **Why:** Matches Swift's native `.inspector` panel and removes the close-on-every-selection friction listed under UX issues. This is the "elevation" version of the UX fix.
- **How:** Replace the `Sheet` with `ResizablePanelGroup`+`ResizablePanel`+`ResizableHandle` (shadcn ships this).

### [Gallery] Pre-warm full image cache on hover — **Low**

- **Where:** `gallery-view.tsx:989` (`ThumbnailTile`)
- **Why:** Combined with the adjacent-prefetch fix, hover-prefetch makes mouse navigation feel instantaneous.
- **How:** `onMouseEnter` triggers a debounced background `loadFullImage` for that `imageId` into the same `useRef` cache.

### [Settings] Show vault statistics — **Low**

- **Where:** `settings.tsx` (new card)
- **Why:** Power users want totals: image count, category count, vault size on disk, last modified. Swift doesn't show these either, so this is a genuine elevation.
- **How:** Add a new `<Card>` "Statistics" with `Field`s for each metric, fetched from main process once on settings open.

### [Bulk] Drag-and-drop overlay everywhere — **Low**

- **Where:** new global handler
- **Why:** Once the drop-zone fix is in for `BulkEmpty`, take it further: a `dragover` on the renderer window shows a full-screen overlay "Drop to import" that navigates to Bulk Ingest automatically.

### [Splash] Recent vaults list — **Low**

- **Where:** `LockedSplash`
- **Why:** Users with multiple vaults currently re-select the file every launch.
- **How:** Persist last-opened vault paths in `localStorage`; render them as a list under the "Open" card so a single click reopens.

### [Tags] Tag rename / merge actions — **Med**

- **Where:** `tags.tsx`
- **Why:** Swift doesn't have these either; would be a true elevation for managing accumulated tag noise after large ingests.
- **How:** Context-menu on each tag → "Rename…" (Dialog with input) / "Merge into…" (Dialog with combobox); main-process IPC rewrites tag occurrences and refreshes the index.

---

Summary: 97 findings across 5 areas (Splash 15, Gallery+Inspector 23, Categories+Tags 22, Bulk 19, Shell+Settings 18), deduped where they overlapped (lock-mode ToggleGroup, strip virtualization). **Top High-severity items to address first:** welcome screen missing, create/open default lock mode, gallery keyboard nav, strip virtualization, toast misuse, Tags resync inaccessible, tag-count 20-page cap, bulk-ingest intro screen, bulk error retryability, bulk ingest cancel, lock dialog cancel, quick-lock from shell.
