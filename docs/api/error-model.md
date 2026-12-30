# API Error Model

Use consistent JSON errors:

```json
{
  "error": {
    "code": "asset_not_found",
    "message": "Asset not found",
    "details": {},
    "request_id": "..."
  }
}
```

## Rules

- `code` is stable and machine-readable.
- `message` is developer-readable; frontend maps known codes to localized text.
- `details` contains safe structured context only.
- Never include secrets, full local paths, Telegram tokens, or stack traces in public errors.
- Include `request_id` for logs.

## HTTP Status Mapping

- `400`: validation or unsupported operation.
- `401/403`: local request guards (`api_token_required`, `desktop_origin_rejected`; see `cli-endpoints.md`), and `403`
  for what only a shared space's owner may do.
- `404`: missing asset, folder, album, job, space.
- `409`: duplicate conflict, invalid move cycle, state conflict.
- `410`: a shared-space invitation that expired or was cancelled.
- `413`: upload too large.
- `415`: unsupported media type for preview/OCR path.
- `422`: request schema validation.
- `429`: Telegram/rate limit.
- `500`: unexpected internal failure.
- `503`: dependency unavailable, such as Telegram in telegram mode.

## Required Codes

- `asset_not_found`
- `folder_not_found`
- `album_not_found`
- `job_not_found`
- `space_not_found` (`404`, `details: {space_id}`): a `space`/`space_id` that is not mounted on this device, any shared one while `spaces_enabled` is off, and `all` where a route does not allow it. See [`shared-spaces-contract.md`](shared-spaces-contract.md) § 3.
- `space_mismatch` (`400`): a request mixes items of two spaces (for example a new folder whose parent is in another space, or a bulk action over photos of two). Nothing changes.
- `duplicate_asset`
- `invalid_folder_move`
- `unsupported_media_type`
- `playback_unavailable` (`404`, `details: {asset_id}`): `GET /api/assets/{id}/playback` on an asset without a video
  playback copy (`../architecture/video-playback-copies.md` §5).
- `upload_too_large`
- `conflict` (`409`, `details.reason`): a state conflict of the Google Takeout import (`import_running`,
  `invalid_state`; [`takeout-import-contract.md`](takeout-import-contract.md)).
- `not_found` (`404`, `details.import_id`): an unknown Google Takeout import id.
- `storage_unavailable`
- `channel_not_listed` (`503`): a Telegram channel of a shared space could not be located for this account. Not the same
  as having lost it. See [`shared-spaces-contract.md`](shared-spaces-contract.md) § 12.
- `space_uploads_pending` (`409`, `details: {pending, uploads, changes}`): leaving a shared space would lose what this
  device has not sent yet.
- `space_request_changed` (`409`): the keys of a join request are not the ones the organizer was shown.
- `space_readmission_unconfirmed` (`409`): giving a member new keys needs the organizer to compare the safety emojis.
- `vault_not_ready` (`409`): the personal vault is not open on this device, or its sync is not attached to it yet
  (moments after it is created or unlocked). Try again.
- `spaces_disabled` (`404`): shared spaces are off (`BENTO_SPACES_ENABLED=false`), the library is local or the build has no Telegram credentials.
- `space_owner_required` (`403`): only the space's owner may do this.
- `space_purge_not_allowed` (`403`): only the space's owner or whoever added an item may delete it forever.
- `space_invite_expired`, `space_invite_revoked` (`410`): ask the organizer for another invitation.
- `avatar_not_found` (`404`): that person has no profile photo.
- Every other `space_*` code: [`shared-spaces-contract.md`](shared-spaces-contract.md) § 12. No error repeats an
  invitation link.
- `telegram_not_configured`
- `ocr_disabled`
- `embeddings_disabled`
- `job_not_retryable`
- `validation_failed`
- `settings_revision_conflict`
- `settings_probe_failed`
- `settings_source_locked`
- `smart_search_state_conflict` (`409`, `details: {state, event}`): the smart search action is not allowed in the current state (maps the domain's `illegal_smart_search_transition`).
- `smart_search_no_space` (`409`, `details: {required_bytes, free_bytes}`): less free disk than the model size plus 10 %.
- `smart_search_device_unsupported` (`409`): this phone cannot run search by meaning (its CPU lacks the instructions the query model was built for, or it has less than 5 GiB of RAM). Also returned by `POST /api/smart-search/images/activate` on Android.
- `invalid_model_spec` (`400`): unknown smart search model id, unsupported dimensions, or a malformed model manifest.
- `smart_search_unavailable`: search by meaning is not offered on this platform (for example `embeddings_provider = managed` on Android). A field issue of `POST /api/settings/validate` on `embeddings_provider`; `PATCH /api/settings/values` answers it as `400 validation_failed` with the issue in `details.fields`.

## Warning Codes

Warnings never block a save. They are returned in `warnings` of `POST /api/settings/validate` (`{key, code, message}`) and the UI shows them next to the field.

- `telegram_not_available` (`storage_backend`): this build has no Telegram application credentials; the library stays local.
- `embedding_server_not_local` (`embedding_server_url`): the external embedding server is not on this device (not `localhost` or a loopback address). File text is sent to it to be embedded and leaves the device without Bento's end-to-end encryption.
