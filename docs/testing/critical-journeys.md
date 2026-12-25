# Critical Journeys

These journeys must be covered before release.

1. Fresh clone setup: copy `.env.example`, run Docker Compose, open app.
2. Local mode upload: upload file, see it in Drive, download it.
3. Photo upload: upload image, thumbnail appears, timeline groups by date, lightbox opens.
4. Folder operations: create, rename, move, list, logical delete.
5. Activity visibility: thumbnail/text extraction/OCR/embedding work shows in its group with progress, completes or fails visibly by file name, retry works.
6. Search by filename: result appears without OCR/embeddings.
7. Search by OCR: image/PDF text appears after indexing.
7a. Search by document text with OCR disabled: words inside a `.txt` and inside a PDF's text layer find them (FTS, and search by meaning when embeddings are on).
8. Semantic search: indexed photo appears when embedding provider is enabled or mocked.
9. Disabled embeddings: app still searches by filename/OCR/metadata.
10. Disabled Telegram/local mode: app works with `STORAGE_BACKEND=local`.
11. Telegram mode smoke: with `STORAGE_BACKEND=fake` (and manually with a real account), sign in by QR, create the vault, upload, see the encrypted parts in the Files channel, download, and stream a video range.
12. Manifest export: important events are persisted and JSONL export contains them.
13. Desktop fresh install: install and open on Windows, macOS, and Linux without Docker/Python/Node; local mode reaches a ready window.
14. First-run setup: choose a valid data directory, keep local storage, skip AI, finish, relaunch, and retain choices.
15. Editable settings: change worker/OCR configuration, see validation and restart scope, save, restart only affected sidecars, and observe the new effective revision.
16. Secret safety: after Telegram sign-in and vault creation, relaunch successfully and verify the session, keyring, device key, and wrapping key are absent from SQLite, renderer storage, API responses, exports, and logs; only `data/secure/*.bin` ciphertext exists.
17. Invalid settings rollback: apply an unavailable model/path or broken sidecar setting, fail readiness, restore last-known-good configuration, and keep Settings usable.
18. Legacy migration: preview/import a `.env`, report unknown/locked keys, redact secrets, and stop depending on the file after a successful desktop import.
19. Headless compatibility: Docker environment overrides remain effective, appear locked with source explanation, and existing local-mode journeys remain green.

## Telegram-First Journeys

20. First run end to end: welcome → QR sign-in → vault created (no folder step) → recovery kit saved (PDF on desktop) → library ready; the Telegram account shows the `Bento` chat folder with three muted channels.
21. Second device by code: device A shows a code; device B (not signed in to Telegram) enters it; emojis match; A approves; B is signed in to Telegram and unlocked without the phone; B bootstraps and shows A's library.
22. Second device fallback: relay unavailable; B signs in with its own QR, requests access; A reviews emojis and approves via the Sync channel.
23. Convergence: concurrent rename/move/favorite/album edits and delete/restore on A and B converge identically; purge removes the item everywhere and deletes its Telegram parts.
24. Recovery: a fresh device with only the Telegram account and the recovery code restores the whole library.
25. Device removal: removing B from A closes B's Telegram session (or explains the 24 h restriction), rotates keys, forces a new recovery kit, and B can no longer read new batches.
26. Automatic backup: a new photo in a backed-up folder appears in Photos and on the other device without user action; pause and pause-on-battery stop folder uploads; source deletions never delete from Bento.
27. Inbox: a file forwarded to `Bento · Bandeja` appears in Bento, the message gets ✅, and is removed after the keep window.
28. Share and import: sending a file to a Telegram chat delivers the original; importing media from Saved Messages adds them without duplicates.
29. Offline and flood wait: uploads queue offline and resume; a simulated flood wait shows a calm status and resumes automatically.
30. Tray and deep link: closing the window keeps Bento in the tray with live status; opening `bento://join?v=1&c=…` jumps to the join screen.

## Shared-Space Journeys

The journeys of [the design](../design/shared-spaces.md#journeys-the-program-must-pass), all on the fake Telegram cloud.
Where each one is tested, under `apps/engine/crates`:

- **E2E**: `bento-cli/tests/e2e_spaces.rs` and `spaces_journeys.rs`. Real `bento-sidecar` processes with their workers,
  over HTTP. Linux only.
- **HTTP**: `bento-http/tests/spaces_journeys.rs` and `spaces_journeys_attacks.rs`. Several apps in one process, each with
  its own data directory, account and passes asked for by the test.
- **Devices**: `bento-infrastructure/tests/spaces_lifecycle.rs` and `spaces_lifecycle_keys.rs`. Whole devices without
  HTTP, on a clock moved by hand.

| # | Journey | Tested by |
|---|---|---|
| S1 | Ana creates "Familia" and admits Carlos; she sees what he adds as his | E2E `carlos_in_the_family_space`; Devices `s1_*` |
| S2 | Carlos pairs a second device and the space fills in by itself | E2E `carlos_in_the_family_space`; Devices `s2_*` |
| S3 | Carlos gets everything back with his recovery kit | E2E `carlos_in_the_family_space`; Devices `s3_*` |
| S4 | Ana removes Carlos: his devices lose the space and say so, the others go on, what he still signs is ignored | E2E `the_family_space_loses_a_member_and_ends`; HTTP `s4_*` (old key, leaked new key and another person's name, on every device and on one that arrives later); Devices `s4_*` |
| S5 | Carlos removes his lost phone; its keys open nothing new | E2E `carlos_in_the_family_space`; Devices `s5_*` |
| S6 | Carlos may trash what Ana added, not delete it for good, not even with a forged purge | E2E `carlos_in_the_family_space`; HTTP `s6_*` (files, folder and blob, on every device); Devices `s6_*` |
| S7 | Carlos leaves; his uploads stay and the keys change | E2E `carlos_in_the_family_space`; Devices `s7_*` |
| S8 | Ana deletes the space; nothing of it remains anywhere | E2E `the_family_space_loses_a_member_and_ends`; Devices `s8_*` |
| S9 | Copy and move in both directions, with undo | E2E `files_move_between_a_library_and_the_family_space` and `s9_*` |
| S10 | Ana's engine stops between admitting and giving the keys; it finishes when it starts again | HTTP `s10_*` (restart); Devices `s10_*` (days away, expired invitation) and `spaces_lifecycle_crashes.rs` |
| S11 | Substituted keys show other emojis; a hello without the link's secret gets no grant | HTTP `s11_*` (forged hellos, on every device); Devices `s11_*` |
| S12 | A phone folder pointed at "Familia" uploads there and nowhere else | Engine side: E2E `files_move_between_a_library_and_the_family_space`. On Android: [`SpacesJourneysTest`](android-journeys.md#shared-space-journeys) |
| S13 | A 0.1.0 library upgrades intact with the default, and shows nothing shared while the flag is off | HTTP `s13_*`; `migration_0015_*` in `bento-adapters/src/db/migrations_tests.rs`; `with_the_flag_off_*` in `bento-http/tests/api_spaces.rs` |

These tests say what the engine does. What a client shows ("Añadido por Carlos", the notices, the emojis side by side) is
covered by the component tests of each client. Real Telegram is a manual pass of Stage 40.
