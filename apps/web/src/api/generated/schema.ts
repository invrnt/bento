// generated — do not edit.
// Source: apps/android/core/api/openapi.json (backend OpenAPI snapshot, 3.1.0).
// Regenerate: npm --prefix apps/web run generate:api (after refreshing the snapshot).

export type AccountStatusResponse = {
  account: TelegramAccountResponse | null;
  code_delivery: string | null;
  code_length: number | null;
  error: ErrorBody | null;
  password_hint: string | null;
  qr: QrMatrix | null;
  qr_expires_at: string | null;
  qr_url: string | null;
  step: string;
};

export type AddonListResponse = {
  items: AddonStatusResponse[];
};

export type AddonStatusResponse = {
  bytes_done: number;
  bytes_total: number;
  error: string | null;
  id: string;
  installed: boolean;
  source: string;
  state: string;
};

export type AlbumCreateRequest = {
  space_id?: string | null;
  title: string;
};

export type AlbumItemRequest = {
  asset_id: string;
};

export type AlbumPatchRequest = {
  cover_asset_id?: string | null;
  title?: string | null;
};

export type AlbumResponse = {
  /** Who added it; absent outside shared spaces and until this device knows it. */
  added_by?: SpacePerson | null;
  asset_ids: string[];
  cover_asset_id: string | null;
  created_at: string;
  deleted_at: string | null;
  id: string;
  space_id: string;
  title: string;
  updated_at: string;
};

export type AlbumsResponse = {
  items: AlbumResponse[];
  next_cursor: string | null;
};

export type AssetLookupRequest = {
  sha256?: string[];
  space_id?: string | null;
};

export type AssetMoveRequest = {
  folder_id?: string | null;
};

export type AssetPatchRequest = {
  name: string;
};

export type AssetResponse = {
  /** Who added it; absent outside shared spaces and until this device knows it. */
  added_by?: SpacePerson | null;
  created_at: string;
  date_estimated: boolean;
  duplicate: boolean;
  duration_ms: number | null;
  exif: ExifSummaryResponse | null;
  favorite: boolean;
  filename: string;
  folder_id: string | null;
  height: number | null;
  id: string;
  kind: string;
  locally_available: boolean;
  media_subtype: string | null;
  mime_type: string;
  mode: string;
  motion: boolean;
  offline_pinned: boolean;
  placement: string;
  playback_url: string | null;
  preview_url: string | null;
  previous_version_id: string | null;
  processing_state: string;
  remote_state: string | null;
  replaced_by: string | null;
  rotation: number;
  sha256: string;
  size_bytes: number;
  sources: AssetSourceResponse[];
  space_id: string;
  taken_at: string | null;
  taken_local: string | null;
  taken_offset_min: number | null;
  taken_source: string | null;
  thumbhash: string | null;
  thumbnail_etag: string | null;
  thumbnail_url: string | null;
  updated_at: string;
  width: number | null;
};

export type AssetSourceResponse = {
  added_at: string;
  device_id: string;
  device_name: string | null;
  kind: string;
  label: string | null;
};

export type BackupImportOnceRequest = {
  label?: string | null;
  path: string;
};

export type BackupPolicyPatchRequest = {
  bandwidth_limit_kbps?: number | null;
  camera_auto?: boolean | null;
  include_videos?: boolean | null;
  pause_on_battery?: boolean | null;
  paused?: boolean | null;
};

export type BackupPolicyResponse = {
  bandwidth_limit_kbps: number;
  camera_auto: boolean;
  effective_paused: boolean;
  include_videos: boolean;
  on_battery: boolean;
  pause_on_battery: boolean;
  paused: boolean;
};

export type BackupPowerRequest = {
  on_battery: boolean;
};

export type BackupRemovedResponse = {
  removed: boolean;
};

export type BackupRunNowResponse = {
  accepted: boolean;
  pending: number;
};

export type BackupSourceCreateRequest = {
  bucket_id?: string | null;
  kind?: "folder" | "media_store";
  label?: string | null;
  one_shot?: boolean;
  path?: string | null;
  since_ms?: number | null;
  /** Where its files go; the personal space without it. */
  space_id?: string | null;
};

export type BackupSourcePatchRequest = {
  enabled?: boolean | null;
  label?: string | null;
  since_ms?: number | null;
  /** New destination, for files found from now on. */
  space_id?: string | null;
};

export type BackupSourceResponse = {
  bucket_id: string | null;
  bucket_kind: string | null;
  bytes_pending: number;
  enabled: boolean;
  error: string | null;
  files_done: number;
  files_pending: number;
  files_total: number;
  id: string;
  kind: string;
  label: string;
  last_scan_at: string | null;
  one_shot: boolean;
  path: string;
  since_ms: number | null;
  /** Files whose shared space ended. Choosing a destination now would send them there; without a choice they wait. */
  space_ended_files: number;
  /** Where its new files go. */
  space_id: string;
  state: string;
};

export type BackupSourcesResponse = {
  items: BackupSourceResponse[];
};

export type BackupStatusResponse = {
  last_backup_at: string | null;
  location_access: boolean;
  partial_access: boolean;
  pending: number;
  uploaded_today: number;
  waiting: Record<string, number>;
};

export type BackupSuggestionResponse = {
  bucket_id: string | null;
  bucket_kind: string | null;
  count: number | null;
  is_new: boolean;
  kind: string;
  label: string;
  path: string;
  recommended: boolean;
  size_bytes: number | null;
};

export type BackupSuggestionsAckResponse = {
  acknowledged: number;
};

export type BackupSuggestionsResponse = {
  items: BackupSuggestionResponse[];
};

export type CancelRepairResponse = {
  cancelled_jobs: number;
};

export type CodeRequest = {
  code: string;
};

export type CreateAlbumLinkRequest = {
  /** The album the items come from, so its links can be listed. */
  album_id?: string | null;
  /** Photos and videos in the order the recipient sees them; at most 50. */
  asset_ids: string[];
  /** `en` points the link at the English page. */
  lang?: string;
  /** Shown as the page's title. */
  title?: string | null;
  ttl_days?: 1 | 7;
};

export type CreatePublicLinkRequest = {
  /** `en` points the link at the English page. */
  lang?: string;
  /** `standard`: the preview, at most 1600 px. `original`: the file as backed up, when a browser can show it. */
  quality?: "standard" | "original";
  ttl_days?: 1 | 7;
};

export type CreatedVaultResponse = {
  recovery_code: string;
  recovery_qr: QrMatrix;
  vault: VaultStatusResponse;
};

export type DeviceRemovalPreviewResponse = {
  recipients: DeviceResponse[];
};

export type DeviceRemovalProgressResponse = {
  device_id: string;
  error_code: string | null;
  started_at: string;
  /** running, done or failed. */
  state: string;
  /** The step running now, or where it stopped: keys, grants or recovery_kit. */
  step: string;
  /** Every step, in order. */
  steps: string[];
};

export type DeviceRemovalRequest = {
  exclude_device_ids?: string[];
};

export type DeviceRemovalResponse = {
  device: DeviceResponse;
  recovery_code: string;
  recovery_qr: QrMatrix;
  removed_device_ids: string[];
  telegram_session_closed: boolean;
};

export type DeviceRemovalStatusResponse = {
  /** Null when no removal ran in this engine process. */
  removal: DeviceRemovalProgressResponse | null;
};

export type DeviceRenameRequest = {
  name: string;
};

export type DeviceResponse = {
  added_at: string;
  current: boolean;
  first_seen_at: string | null;
  id: string;
  introduced_by: string | null;
  last_seen_at: string | null;
  name: string;
  needs_review: boolean;
  platform: string;
  removed_at: string | null;
};

export type DevicesResponse = {
  items: DeviceResponse[];
};

export type DriveBreadcrumbResponse = {
  folder_id: string | null;
  name: string;
};

export type DriveItemResponse = {
  asset: AssetResponse | null;
  folder: FolderResponse | null;
  id: string;
  item_count: number | null;
  name: string;
  type: string;
  updated_at: string;
};

export type DriveItemsResponse = {
  breadcrumbs: DriveBreadcrumbResponse[];
  items: DriveItemResponse[];
  next_cursor: string | null;
};

export type DrivePathsRequest = {
  ids?: string[];
};

export type DriveSort = "name" | "modified" | "size" | "kind";

export type EnsureFolderRequest = {
  path: string;
  space_id?: string | null;
};

export type ErrorBody = {
  code: string;
  details: Record<string, unknown>;
  message: string;
};

export type ExifSummaryResponse = {
  camera_make: string | null;
  camera_model: string | null;
  exposure_display: string | null;
  exposure_time_s: number | null;
  f_number: number | null;
  focal_length_mm: number | null;
  iso: number | null;
  latitude: number | null;
  lens_model: string | null;
  longitude: number | null;
};

export type FaceBoxResponse = {
  asset_id: string;
  /** [x, y, w, h], fractions of the photo's preview. */
  box: number[];
  idx: number;
};

export type FavoriteRequest = {
  favorite: boolean;
};

export type FolderCreateRequest = {
  name: string;
  parent_id?: string | null;
  space_id?: string | null;
};

export type FolderPatchRequest = {
  name?: string | null;
  parent_id?: string | null;
};

export type FolderPinRequest = {
  position?: number | null;
};

export type FolderResponse = {
  /** Who added it; absent outside shared spaces and until this device knows it. */
  added_by?: SpacePerson | null;
  created_at: string;
  deleted_at: string | null;
  id: string;
  name: string;
  parent_id: string | null;
  pin_position: number | null;
  space_id: string;
  updated_at: string;
};

export type FreeUpSpaceConfirmRequest = {
  media_ids: string[];
};

export type FreeUpSpaceConfirmResponse = {
  freed: number;
};

export type FreeUpSpaceItemResponse = {
  asset_id: string;
  media_id: string;
  size_bytes: number;
  /** Where its copy is. */
  space_id: string;
};

export type FreeUpSpacePreviewResponse = {
  count: number;
  items: FreeUpSpaceItemResponse[];
  total_bytes: number;
};

export type HTTPValidationError = {
  detail: ValidationError[];
};

export type HealthResponse = {
  status: string;
  storage_backend: string;
  telegram_configured: boolean;
};

export type ImportItemRequest = {
  date_taken_ms?: number | null;
  display_name?: string | null;
  fd_handle: number;
  mime_type?: string | null;
  size_bytes?: number | null;
};

export type ImportResponse = {
  job_id: string;
  queued: number;
};

export type JobResponse = {
  asset_id: string | null;
  attempts: number;
  created_at: string;
  error: string | null;
  id: string;
  max_attempts: number;
  priority: number;
  status: string;
  type: string;
  updated_at: string;
  wait_reason: string | null;
};

export type JobsResponse = {
  items: JobResponse[];
  next_cursor: string | null;
};

export type JoinOwnerResponse = {
  name: string | null;
};

export type JoinSpaceResponse = {
  color: string | null;
  name: string;
};

export type LocalStorageResponse = {
  cache_bytes: number;
  cache_files: number;
  cache_limit_bytes: number;
  pinned_bytes: number;
  pinned_count: number;
  thumbs_bytes: number;
};

/**
 * A file on this computer, read in place by the engine (never moved or changed). The desktop app sends these
 * for dropped files the web view can't read, such as Windows paths over 260 characters.
 */
export type LocalUploadRequest = {
  folder_id?: string | null;
  mode?: string | null;
  path: string;
  space_id?: string | null;
};

export type OfflinePinResponse = {
  asset_id: string;
  downloading: boolean;
  pinned: boolean;
};

/** The number the person picked. Required when the session shows number_entry; a wrong one refuses the request (pairing_number_mismatch). */
export type PairingApproveRequest = {
  number?: number | null;
};

export type PairingErrorResponse = {
  code: string;
  message: string;
};

export type PairingJoinRequest = {
  code: string;
};

export type PairingPeerResponse = {
  device_name: string;
  platform: string;
};

export type PairingPhoneRequest = {
  /** The phone number of the Telegram account, as typed (digits, spaces, +, -, parentheses; 6 to 15 digits). */
  phone: string;
};

export type PairingRequestItem = {
  created_at: string;
  device_name: string;
  id: string;
  platform: string;
};

export type PairingRequestsResponse = {
  items: PairingRequestItem[];
};

export type PairingResponse = {
  code: string | null;
  error: PairingErrorResponse | null;
  expires_at: string;
  /** Guest only: the device behind the number approved; the person confirms here that it was them. */
  host_approved: boolean;
  id: string;
  link: string | null;
  /** Guest only, with number confirmation: the number the new device shows. The host never gets it. */
  number: number | null;
  /** Host only: approving needs {number}, typed by the person from the new device's screen; a wrong one refuses the request. */
  number_entry: boolean;
  peer: PairingPeerResponse | null;
  qr: QrMatrix | null;
  role: string;
  sas: string[] | null;
  state: string;
  telegram_qr: QrMatrix | null;
  transport: string;
  vault: PairingVaultResponse | null;
  /** Guest only: started from "Sign in with my phone" (`POST /api/pairing/phone`); shows `number` once a device of that account joins. */
  via_phone: boolean;
  web_link: string | null;
};

/** Shown by a Sync-channel guest next to the emojis; `devices_count` is the host's unverified claim. */
export type PairingVaultResponse = {
  created_at: string | null;
  devices_count: number | null;
};

export type PasswordRequest = {
  password: string;
};

export type PeopleDeletedResponse = {
  photos: number;
};

export type PeopleListResponse = {
  items: PersonResponse[];
  status: PeopleStatusResponse;
};

export type PeopleSettingsRequest = {
  enabled: boolean;
};

export type PeopleStatusResponse = {
  analyzed: number;
  /** The face addon is installed on this device. */
  analyzer_available: boolean;
  enabled: boolean;
  faces: number;
  /** Cats and dogs found. */
  pets: number;
  /** Photos where pets were looked for. */
  pets_analyzed: number;
  /** The pets addon is installed on this device. */
  pets_available: boolean;
  photos: number;
};

export type PeopleSuggestionAnswerRequest = {
  /** People the faces are not. */
  different?: string[];
  /** `asset_id:idx` keys. */
  faces: string[];
  /** The person the faces are. */
  same?: string | null;
};

export type PeopleSuggestionResponse = {
  /** One or two, the closest first. */
  candidates: PersonResponse[];
  /** `asset_id:idx` keys to answer with. */
  faces: string[];
  /** The `grp_…` id of the group that is asked about. */
  id: string;
  /** `person`, `cat` or `dog`. */
  kind: string;
  photo_count: number;
  /** Up to four crops to show. */
  samples: FaceBoxResponse[];
};

export type PeopleSuggestionUndoRequest = {
  /** `asset_id:idx` keys. */
  faces: string[];
  /** The people named in the answer. */
  people: string[];
};

export type PeopleSuggestionsResponse = {
  items: PeopleSuggestionResponse[];
};

export type PersonFacesRequest = {
  /** `asset_id:idx` keys. */
  faces: string[];
};

export type PersonMergeRequest = {
  into: string;
};

export type PersonPatchRequest = {
  hidden?: boolean | null;
  name?: string | null;
};

export type PersonPhotosResponse = {
  items: AssetResponse[];
  next_cursor: string | null;
};

export type PersonResponse = {
  cover: FaceBoxResponse | null;
  face_count: number;
  hidden: boolean;
  /** A person id, or the `grp_…` id of a group nobody named yet. */
  id: string;
  /** `person`, `cat` or `dog`. */
  kind: string;
  name: string | null;
  named: boolean;
  photo_count: number;
};

export type PhoneRegistrationRequest = {
  /** Absent keeps the push address; null clears it. */
  push?: PushTarget | null;
};

export type PhoneRegistrationResponse = {
  /** The relay can wake this device with a push. */
  push: boolean;
  /** Registered in the relay mailbox of this account's phone number. */
  registered: boolean;
};

export type PhoneRequest = {
  phone: string;
};

export type PhotoBulkRequest = {
  action: "favorite" | "unfavorite" | "trash" | "add_to_album" | "move" | "shift_date" | "set_date";
  album_id?: string | null;
  asset_ids?: string[];
  delta_minutes?: number | null;
  folder_id?: string | null;
  offset_min?: number | null;
  selection_id?: string | null;
  taken_local?: string | null;
};

export type PhotoBulkResponse = {
  count: number;
};

export type PhotoCleanupGroupResponse = {
  assets: AssetResponse[];
  keep_asset_id: string | null;
  key: string;
  selected_asset_ids: string[];
  selected_bytes: number;
  total_bytes: number;
};

export type PhotoCleanupResponse = {
  groups: PhotoCleanupGroupResponse[];
  kind: "similar" | "screenshots" | "large_videos";
  pending: number;
  selected_bytes: number;
  truncated: boolean;
};

export type PhotoDateRequest = {
  offset_min?: number | null;
  taken_local: string;
};

export type PhotoFaceResponse = {
  /** [x, y, w, h], fractions of the photo's preview. */
  box: number[];
  idx: number;
  /** `person`, `cat` or `dog`. */
  kind: string;
  name: string | null;
  person_id: string | null;
  small: boolean;
};

export type PhotoFacesResponse = {
  items: PhotoFaceResponse[];
};

export type PhotoMemoriesResponse = {
  items: PhotoMemoryResponse[];
};

export type PhotoMemoryResponse = {
  count: number;
  cover_asset_id: string;
  cursor: string;
  day: string;
  years_ago: number;
};

export type PhotoRotateRequest = {
  degrees: 90 | -90 | 180;
};

export type PhotoSelectionRequest = {
  asset_ids?: string[];
  filter?: string;
  from_local?: string | null;
  space_id?: string | null;
  to_local?: string | null;
};

export type PhotoSelectionResponse = {
  count: number;
  selection_id: string;
};

export type PhotoTimelineGroupResponse = {
  assets: AssetResponse[];
  date: string;
};

export type PhotoTimelineIndexResponse = {
  months: PhotoTimelineMonthResponse[];
};

export type PhotoTimelineMonthResponse = {
  count: number;
  first_cursor: string;
  month: string;
};

export type PhotoTimelineResponse = {
  groups: PhotoTimelineGroupResponse[];
  next_cursor: string | null;
};

export type PublicLinkResponse = {
  /** The album the link was made from, if any. */
  album_id: string | null;
  /** The photo or video; for an album, its first item. */
  asset_id: string;
  /** An album's items, in order; empty for one photo or video. */
  asset_ids: string[];
  created_at: string;
  expires_at: string;
  /** The name the recipient sees (an album's title or its first item's name). */
  filename: string;
  id: string;
  /** `photo`, `video` or `album`. */
  kind: "photo" | "video" | "album";
  quality: "standard" | "original";
  size_bytes: number;
  /** The full link, key included in the fragment: whoever has it sees the photo. */
  url: string;
};

export type PublicLinksResponse = {
  /** False when this engine cannot create links (no Telegram backend); clients hide the action. */
  available: boolean;
  items: PublicLinkResponse[];
};

/** Where the relay sends wake-up pushes: a Firebase Cloud Messaging token, or a Web Push (UnifiedPush) subscription with its RFC 8291 key and auth secret (base64url). */
export type PushTarget = {
  auth?: string;
  endpoint?: string;
  p256dh?: string;
  token?: string;
  type: "fcm" | "webpush";
};

/**
 * QR modules as rows of "0"/"1" so the renderer can draw it without HTML injection.
 *
 * `logo_modules` is the side, in modules, of the centred square the renderer
 * clears to draw the Bento mark; 0 means a plain code with no logo.
 */
export type QrMatrix = {
  logo_modules: number;
  rows: string[];
  size: number;
};

export type QuickAccessFolderResponse = {
  folder: FolderResponse;
  item_count: number;
};

export type QuickAccessResponse = {
  pinned: QuickAccessFolderResponse[];
  recent: AssetResponse[];
  starred: AssetResponse[];
};

export type RecoveryCodeRequest = {
  recovery_code: string;
};

export type RecoveryCodeResponse = {
  recovery_code: string;
  recovery_qr: QrMatrix;
};

export type ReindexEstimateResponse = {
  estimated_seconds: number | null;
  files: number;
  scope: RepairScope;
};

export type ReindexRequest = {
  scope?: RepairScope | null;
};

export type ReindexResponse = {
  created: boolean;
  enqueued: number;
  job_ids: string[];
  repair_id: string;
};

export type RepairScope = "missing_only" | "all";

export type SearchDeviceFacetResponse = {
  id: string;
  name: string | null;
};

export type SearchFacetResponse = {
  count: number;
  type: string;
};

export type SearchItemResponse = {
  asset_id: string | null;
  folder_id: string | null;
  folder_name: string | null;
  id: string;
  match_reasons: string[];
  mime_type: string | null;
  origin: string | null;
  processing_state: string | null;
  reason: string;
  score: number;
  size_bytes: number | null;
  snippet: SearchSnippetResponse | null;
  space_id: string;
  subtitle: string | null;
  thumbnail_url: string | null;
  title: string;
  type: string;
  updated_at: string | null;
};

/** `GET /search?origin=`: how this device obtained the asset (`assets.origin`, device-local). */
export type SearchOrigin = "device" | "peer" | "telegram" | "telegram_inbox" | "telegram_import";

export type SearchResponse = {
  devices: SearchDeviceFacetResponse[];
  facets: SearchFacetResponse[];
  items: SearchItemResponse[];
  next_cursor: string | null;
};

export type SearchResultType = "asset" | "folder" | "photo" | "video" | "document" | "pdf_page" | "ocr_block" | "album";

export type SearchSnippetResponse = {
  highlights: [number, number][];
  source: string;
  text: string;
};

export type SecretReferenceRequest = {
  configured: boolean;
  reference?: string | null;
};

export type SettingsDraftRequest = {
  run_probes?: boolean;
  secret_references?: Record<string, SecretReferenceRequest>;
  values?: Record<string, unknown>;
};

export type SettingsImportPreviewRequest = {
  content: string;
};

export type SettingsPatchRequest = {
  revision: number;
  run_probes?: boolean;
  secret_references?: Record<string, SecretReferenceRequest>;
  values?: Record<string, unknown>;
};

export type SettingsResponse = {
  data_paths: Record<string, string>;
  embeddings_enabled: boolean;
  embeddings_state: string;
  model_available: boolean;
  ocr_enabled: boolean;
  ocr_state: string;
  storage_backend: string;
  storage_maintenance: StorageMaintenanceStatusResponse;
  telegram_configured: boolean;
  telegram_enabled: boolean;
  worker_concurrency: number;
  worker_status: string;
};

export type ShareRequest = {
  caption?: string | null;
  chat_id: number;
  /** `original`, or `playback`: a video's lighter playback copy (needs `playback_url` on the asset). */
  version?: "original" | "playback";
};

export type ShareResponse = {
  /** Telegram's copy from an earlier send, or the message the file was imported from, went out: nothing was uploaded. */
  reused: boolean;
  sent: boolean;
};

export type SmartSearchActivateRequest = {
  dims?: number | null;
  model_id?: string | null;
};

export type SmartSearchDownloadResponse = {
  bytes_done: number;
  bytes_total: number;
};

export type SmartSearchImagesResponse = {
  bytes_done: number;
  bytes_total: number;
  download_host: string;
  error_code: string | null;
  size_bytes: number;
  state: string;
};

export type SmartSearchIndexingResponse = {
  done: number;
  total: number;
};

export type SmartSearchModelResponse = {
  dims: number;
  display_name: string;
  download_host: string;
  license_spdx: string;
  license_url: string;
  model_id: string;
  size_bytes: number;
};

export type SmartSearchStatusResponse = {
  can_use_now: boolean;
  /** This device can run search by meaning: always on desktops; a phone needs the in-process query model for its CPU and at least 5 GiB of RAM. Activation answers 409 smart_search_device_unsupported otherwise. */
  device_supported: boolean;
  download: SmartSearchDownloadResponse;
  error_code: string | null;
  failed_step: string | null;
  free_bytes: number;
  images: SmartSearchImagesResponse | null;
  indexing: SmartSearchIndexingResponse;
  locked: boolean;
  model: SmartSearchModelResponse;
  search_available: boolean;
  space_id: string | null;
  state: string;
  suggest_in_onboarding: boolean;
  update_available: SmartSearchUpdateResponse | null;
  waiting_network: boolean;
};

export type SmartSearchUpdateProgressResponse = {
  bytes_done: number;
  bytes_total: number;
  state: string;
};

export type SmartSearchUpdateResponse = {
  progress: SmartSearchUpdateProgressResponse | null;
  revision: string;
  size_bytes: number;
};

export type SortOrder = "asc" | "desc";

export type SpaceApproveRequest = {
  emojis_match?: boolean;
  /** The key that was shown (base64url), or null when none was. */
  sign_pub?: string | null;
  user_id: number;
};

export type SpaceCommentRequest = {
  text: string;
};

export type SpaceCommentResponse = {
  author_user_id: number;
  can_delete: boolean;
  can_edit: boolean;
  /** When its author wrote it, by their clock. */
  created_at: string | null;
  deleted: boolean;
  deleted_by_user_id: number | null;
  edited: boolean;
  id: string;
  /** Still only on this device. */
  pending: boolean;
  /** Null once deleted. */
  text: string | null;
};

export type SpaceCreateRequest = {
  /** One of `indigo`, `shu`, `green`, `amber`. */
  color: string;
  /** 1 to 64 of `A-Z a-z 0-9 _ -`, made by the client for this creation. Asking again with it answers with the same space. */
  creation_id?: string | null;
  name: string;
};

export type SpaceDeleteRequest = {
  /** The space's name. */
  confirm_name: string;
};

export type SpaceDeletedResponse = {
  deleted: boolean;
};

export type SpaceDismissedResponse = {
  dismissed: boolean;
};

export type SpaceEventAckItem = {
  count: number;
  id: string;
  last_at: string;
};

export type SpaceEventItemResponse = {
  asset_id: string;
  folder_id: string | null;
  /** One of `image`, `video`, `document`, `pdf`, `audio`, `other`. */
  kind: string;
  name: string;
};

export type SpaceEventResponse = {
  count: number;
  /** `YYYY-MM-DD` in the time zone of this device. */
  day: string;
  /** Stable: `<kind>:<user_id>:<day>`. */
  id: string;
  /** One of `added`, `trashed`. */
  kind: string;
  last_at: string;
  /** Of `count`, the photos and videos. */
  media_count: number;
  /** Post a system notification for it now, then acknowledge it as `notified`. */
  notify: boolean;
  /** Newest first, at most 50. */
  sample_asset_ids: string[];
  /** The items of `sample_asset_ids`, in the same order. */
  samples: SpaceEventItemResponse[];
  /** Acknowledged as `seen` on this device and nothing came in since. */
  seen: boolean;
  user: SpaceEventUserResponse;
};

export type SpaceEventUserResponse = {
  /** Null until the member's name arrives. */
  name: string | null;
  user_id: number;
};

export type SpaceEventsAckRequest = {
  items: SpaceEventAckItem[];
  mark: "seen" | "notified";
};

export type SpaceEventsResponse = {
  items: SpaceEventResponse[];
};

export type SpaceInviteApprovedResponse = {
  name: string;
  user_id: number;
};

export type SpaceInviteOutcomeResponse = {
  /** Null when another device ended it. */
  finished_at: string | null;
  /** It was for a member who asked for access again. */
  readmission: boolean;
  /** One of `granted`, `cancelled`, `expired`, `keys_changed`, `keys_in_use`, `member_gone`, `ended`. */
  result: string;
  /** Who it was approved for. With `granted`, who got in: not necessarily who was approved here. */
  user_id: number | null;
};

export type SpaceInviteRequestResponse = {
  /** Null when it is not known: someone who asks for access again. */
  is_contact: boolean | null;
  name: string;
  requested_at: string;
  /** One of `pending`, `approved`, `dismissed`. */
  state: string;
  user_id: number;
  username: string | null;
};

export type SpaceInviteResponse = {
  approved: SpaceInviteApprovedResponse | null;
  created_at: string;
  expires_at: string;
  id: string;
  /** Requests whose device already showed its keys. */
  introduced: SpaceRequestKeysResponse[];
  /** Secret. Null once the invitation is not open. */
  link: string | null;
  /** How it ended. Null while it is `open` or `approved`. */
  outcome: SpaceInviteOutcomeResponse | null;
  qr: QrMatrix | null;
  /** Active members who ask again with new keys: approving needs `sign_pub` and `emojis_match`. */
  readmissions: SpaceRequestKeysResponse[];
  requests: SpaceInviteRequestResponse[];
  space_id: string;
  /** One of `open`, `approved`, `completed`, `revoked`, `expired`. */
  state: string;
  web_link: string | null;
};

export type SpaceInvitesResponse = {
  items: SpaceInviteResponse[];
};

export type SpaceJoinPreviewResponse = {
  already_member: boolean;
  can_join: boolean;
  expires_at: string;
  owner: JoinOwnerResponse;
  reason: string | null;
  space: JoinSpaceResponse;
  space_id: string;
};

export type SpaceJoinResponse = {
  created_at: string;
  error: SyncErrorResponse | null;
  expires_at: string;
  id: string;
  owner: JoinOwnerResponse;
  /** This account was already in the space when it asked: while `joining`, the keys wait for the organizer to compare the emojis. */
  readmission: boolean;
  /** What to compare with the organizer's screen; empty once the join needs its keys no more. */
  safety_emojis: string[];
  space: JoinSpaceResponse;
  space_id: string;
  /** One of `waiting_approval`, `joining`, `bootstrapping`, `completed`, `rejected`, `expired`, `cancelled`, `failed`. */
  state: string;
};

export type SpaceJoinsResponse = {
  items: SpaceJoinResponse[];
};

export type SpaceLeaveRequest = {
  discard_pending?: boolean;
};

export type SpaceLeftResponse = {
  left: boolean;
};

export type SpaceLikeRequest = {
  liked: boolean;
};

export type SpaceLinkRequest = {
  link: string;
};

export type SpaceMemberRemovalResponse = {
  member: SpaceMemberResponse;
  /** Telegram took them out already; the removal ends when `Space.pending_removals` drops them. */
  telegram_removed: boolean;
};

export type SpaceMemberResponse = {
  added_at: string;
  /** The member was verified with another key. */
  key_changed: boolean;
  left_at: string | null;
  me: boolean;
  name: string;
  removed_at: string | null;
  /** One of `owner`, `member`. */
  role: string;
  /** What both people compare; null for `me` and while the space's keys are not open here. */
  safety_emojis: string[] | null;
  user_id: number;
  username: string | null;
  /** This person compared the emojis of the member's present key. */
  verified: boolean;
};

export type SpaceMembersResponse = {
  items: SpaceMemberResponse[];
};

export type SpaceOwnerResponse = {
  name: string;
  user_id: number;
};

/** Someone of a shared space. `name` is null when this device does not know it. */
export type SpacePerson = {
  name: string | null;
  user_id: number;
};

export type SpaceRejectRequest = {
  user_id: number;
};

/** The exact key a request comes with and the emojis to compare it by. */
export type SpaceRequestKeysResponse = {
  safety_emojis: string[];
  /** base64url; send it back in the approval. */
  sign_pub: string;
  user_id: number;
};

/** The personal space has no name, color or owner. */
export type SpaceResponse = {
  bootstrap: SyncBootstrapResponse | null;
  color: string | null;
  created_at: string;
  /** Deletion was asked for and is under way. */
  deleting: boolean;
  ended_at: string | null;
  /** For the owner, the `details` of `space_keys_missing` tell what a repair would do: `epoch` and `repair`, with `removes` (`user_id` and `name`, or null when nobody goes) and `may_lose_content`. */
  error: SyncErrorResponse | null;
  id: string;
  joined_at: string | null;
  /** One of `personal`, `shared`. */
  kind: string;
  /** Leaving was asked for and is under way. */
  leaving: boolean;
  members_count: number;
  name: string | null;
  notify: boolean;
  owner: SpaceOwnerResponse | null;
  /** User ids being removed. A removal is done only once its id is gone from here. */
  pending_removals: number[];
  pending_requests: number;
  /** Access is being repaired. */
  repairing: boolean;
  /** One of `owner`, `member`. */
  role: string;
  /** One of `active`, `bootstrapping`, `left`, `removed`, `closed`. */
  state: string;
  usage: SpaceUsageResponse;
};

export type SpaceSocialLikesResponse = {
  count: number;
  liked_by_me: boolean;
  user_ids: number[];
};

export type SpaceSocialResponse = {
  asset_id: string;
  /** In the order of the space's channel; this device's unposted ones last. */
  comments: SpaceCommentResponse[];
  likes: SpaceSocialLikesResponse;
  /** This person. */
  me_user_id: number;
  /** Active members whose Bento may not show likes and comments yet. */
  not_reading_user_ids: number[];
  space_id: string;
};

export type SpaceTransferFailureResponse = {
  /** The original. */
  asset_id: string;
  code: string;
};

export type SpaceTransferRequest = {
  asset_ids?: string[];
  /** Their whole content goes with them, and the tree is kept. */
  folder_ids?: string[];
  mode: "copy" | "move";
  /** Of POST /photos/selection, instead of asset_ids. At most 50,000 items. */
  selection_id?: string | null;
  target_album_id?: string | null;
  /** Without it photos are placed by date and files at the root. */
  target_folder_id?: string | null;
  target_space_id: string;
};

export type SpaceTransferResponse = {
  cancelled: number;
  /** Items whose copy is in the target space, the done ones included. */
  copied: number;
  created_at: string;
  /** For a move, items whose original is in the trash of its space. */
  done: number;
  failed: number;
  /** At most 100. */
  failures: SpaceTransferFailureResponse[];
  finished_at: string | null;
  id: string;
  /** One of `copy`, `move`. */
  mode: string;
  source_space_id: string;
  /** One of `running`, `completed`, `failed`, `cancelled`. */
  state: string;
  target_album_id: string | null;
  target_space_id: string;
  total: number;
  undoable: boolean;
  undone_at: string | null;
};

export type SpaceTransferStartResponse = {
  /** Files to copy, those inside the folders included. */
  accepted: number;
  transfer_id: string;
};

export type SpaceTransfersResponse = {
  items: SpaceTransferResponse[];
};

export type SpaceUpdateRequest = {
  color?: string | null;
  name?: string | null;
  notify?: boolean | null;
};

export type SpaceUsageResponse = {
  bytes: number;
  files: number;
};

export type SpaceVerifyRequest = {
  /** The emojis that were on the screen: 409 `space_request_changed` when they are no longer the member's. */
  safety_emojis?: string[] | null;
  verified: boolean;
};

export type SpacesResponse = {
  can_create: boolean;
  /** Whether shared spaces are on. While they are off, every other route of shared spaces answers `spaces_disabled`. */
  enabled: boolean;
  items: SpaceResponse[];
  limit: number;
};

export type StorageMaintenanceStatusResponse = {
  can_reclaim: boolean;
  connection_state: string;
  fully_remote: boolean;
  local_blob_count: number;
  reclaimable_bytes: number;
  reclaimable_files: number;
  telegram_blob_count: number;
};

export type StorageReclaimResponse = {
  deleted_files: number;
  freed_bytes: number;
  retained_bytes: number;
  retained_files: number;
  skipped_recent_files: number;
};

export type SyncBootstrapResponse = {
  done: number;
  total: number;
};

export type SyncErrorResponse = {
  code: string;
  details: Record<string, unknown>;
  message: string;
};

export type SyncNowResponse = {
  accepted: boolean;
};

export type SyncSpaceStatusResponse = {
  bootstrap: SyncBootstrapResponse | null;
  error: SyncErrorResponse | null;
  last_pull_at: string | null;
  pending_ops: number;
  space_id: string;
  state: string;
};

export type SyncStatusResponse = {
  bootstrap: SyncBootstrapResponse | null;
  error: SyncErrorResponse | null;
  last_pull_at: string | null;
  last_push_at: string | null;
  pending_ops: number;
  spaces: SyncSpaceStatusResponse[];
  state: string;
  waiting: Record<string, number>;
  waiting_until: string | null;
};

export type TakeoutAlbumCountResponse = {
  items: number;
  /** The album's Takeout folder: tells apart albums with the same title (`Trip`, `Trip(1)`). */
  key: string;
  title: string;
};

export type TakeoutImportResponse = {
  albums: number;
  created_at: string;
  current: string | null;
  duplicates: number;
  errors: TakeoutItemErrorResponse[];
  failed: number;
  finished_at: string | null;
  id: string;
  imported: number;
  /** Why the engine stopped the import: `paused` with `storage_full` or `storage_unavailable`; `failed` with a planning reason (`not_a_takeout`, `not_found`, `unreadable_zip`, `too_many_entries`, `unsupported_source`, `planning_failed`). Null otherwise, also when the person paused it. */
  reason: string | null;
  skipped: number;
  sources: TakeoutImportSourceResponse[];
  status: "planning" | "importing" | "paused" | "source_missing" | "done" | "cancelled" | "failed";
  total: number;
  updated_at: string;
};

export type TakeoutImportSourceResponse = {
  available: boolean;
  kind: "zip" | "folder";
  path: string;
};

export type TakeoutImportsResponse = {
  imports: TakeoutImportResponse[];
};

export type TakeoutItemErrorResponse = {
  error: string;
  path: string;
};

export type TakeoutPathsRequest = {
  paths: string[];
};

export type TakeoutPreviewResponse = {
  albums: TakeoutAlbumCountResponse[];
  edited_copies: number;
  favorites: number;
  photos: number;
  skipped_trash: number;
  sources: TakeoutPreviewSourceResponse[];
  total_bytes: number;
  videos: number;
  with_location: number;
  without_sidecar: number;
};

export type TakeoutPreviewSourceResponse = {
  entries: number;
  kind: "zip" | "folder";
  path: string;
};

export type TelegramAccountResponse = {
  display_name: string;
  phone_masked: string | null;
  premium: boolean;
  user_id: number;
  username: string | null;
};

export type TelegramChatResponse = {
  id: number;
  kind: string;
  title: string;
};

export type TelegramChatsResponse = {
  items: TelegramChatResponse[];
};

export type TelegramMediaPageResponse = {
  items: TelegramMediaResponse[];
  next_cursor: string | null;
};

export type TelegramMediaResponse = {
  date: string;
  filename: string;
  kind: string;
  message_id: number;
  size_bytes: number | null;
};

export type TelemetryBatch = {
  day: string;
  events: Record<string, unknown>[];
  [key: string]: unknown;
};

export type TelemetryLevelRequest = {
  level: "off" | "minimal";
};

export type TelemetryResponse = {
  install: string | null;
  level: "off" | "minimal";
  locked: boolean;
  pending: TelemetryBatch[];
  sent: TelemetrySentBatch[];
  source: "default" | "saved" | "do_not_track" | "environment" | "automation";
};

export type TelemetrySentBatch = {
  batch: TelemetryBatch;
  sent_at: string;
};

export type TrashIdsRequest = {
  ids?: string[];
};

export type TrashItemResponse = {
  /** Who added it; absent outside shared spaces and until this device knows it. */
  added_by?: SpacePerson | null;
  deleted_at: string;
  /** Who trashed it; absent outside shared spaces and until this device knows it. */
  deleted_by?: SpacePerson | null;
  id: string;
  name: string;
  purge_at: string;
  size_bytes: number;
  space_id: string;
  thumbnail_url: string | null;
  type: string;
};

export type TrashListResponse = {
  items: TrashItemResponse[];
  next_cursor: string | null;
};

export type UploadPlanRequest = {
  /** Contents of picked `.gitignore` files by path. */
  gitignores?: Record<string, string>;
  /** POSIX paths of the picked files, relative to the pick. */
  paths?: string[];
};

/** Which picked files a folder upload sends (indexes into `paths`) and what it leaves out. */
export type UploadPlanResponse = {
  kept: number[];
  skipped: UploadPlanSkipped[];
};

export type UploadPlanSkipped = {
  files: number;
  path: string;
  reason: "version_control" | "dependencies" | "python_environment" | "build_output" | "cache" | "gitignore";
};

export type ValidationError = {
  ctx: Record<string, unknown>;
  input: unknown;
  loc: (string | number)[];
  msg: string;
  type: string;
};

export type VaultCreationResponse = {
  error_code: string | null;
  state: string;
  steps: VaultCreationStepResponse[];
};

export type VaultCreationStepResponse = {
  state: string;
  step: string;
};

export type VaultStatusResponse = {
  created_at: string | null;
  creation: VaultCreationResponse | null;
  devices_count: number;
  other_vaults: number;
  reason: string | null;
  recovery_kit_saved: boolean;
  recovery_kit_stale: boolean;
  state: string;
  usage: VaultUsageResponse;
  vault_id: string | null;
};

export type VaultUsageResponse = {
  bytes: number;
  files: number;
};

export type VerifyResponse = {
  valid: boolean;
};

export type VersionResponse = {
  environment: string;
  name: string;
  version: string;
};

export type WorkAttentionItem = {
  asset_id: string | null;
  can_retry: boolean;
  error_code: string;
  failed_at: string;
  file_name: string | null;
  group: WorkGroupId;
  job_id: string;
  message: string;
  next_retry_at: string | null;
};

export type WorkGroupId = "smart_search" | "uploads" | "downloads" | "text_extraction" | "thumbnails" | "sync" | "trash";

export type WorkGroupSummary = {
  bytes_done: number | null;
  bytes_total: number | null;
  current_item: string | null;
  done: number;
  eta_seconds: number | null;
  id: WorkGroupId;
  rate_per_min: number | null;
  state: "active" | "idle" | "paused";
  total: number;
};

export type WorkHeadline = {
  eta_seconds: number | null;
  group: WorkGroupId | null;
  state: "idle" | "working" | "paused" | "attention";
};

export type WorkRepair = {
  done: number;
  id: string;
  scope: RepairScope;
  state: "queued" | "running";
  total: number;
};

export type WorkSummaryResponse = {
  attention: WorkAttentionItem[];
  groups: WorkGroupSummary[];
  headline: WorkHeadline;
  paused: boolean;
  repair: WorkRepair | null;
  up_to_date: WorkGroupId[];
};

export type bento__interfaces__http__routes_android__ImportRequest = {
  album_id?: string | null;
  folder_id?: string | null;
  items: ImportItemRequest[];
  space_id?: string | null;
};

export type bento__interfaces__http__routes_telegram__ImportRequest = {
  all?: boolean;
  chat_id: number;
  message_ids?: number[] | null;
  space_id?: string | null;
};
