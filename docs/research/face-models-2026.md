# Face Detection and Recognition Models for On-Device People (research, 2026-12-29)

Purpose: pick the detector and the face-embedding model for a possible on-device **People** feature (find faces, group them by person, let the owner name them). Face recognition is still a non-goal in `ROADMAP.md` and `design/photo-backup.md`; this note is input for that decision, not a design.

Hard requirements: runs on the device through ONNX Runtime (Bento already ships it for the `ocr` addon), **weights that allow commercial use** (Bento may be monetized), small enough to download on demand, and nothing leaves the device.

All facts were checked on 2026-12-29. Measurements are from `scripts/spikes/faces/` (scripts, raw results and how to re-run them).

## Candidates and licenses

The license that matters is the one on the **weights**, not the code. Most academic face models are trained on MS1M, WebFace4M/42M/260M, Glint360K, CASIA-WebFace or VGGFace2, which are research-only (MS1M and VGGFace2 were withdrawn), and their authors restrict the weights to non-commercial research.

### Recognition (face → embedding)

| Model | Weights license | Training data | File | Dim | Notes |
|---|---|---|---|---|---|
| **SFace** (OpenCV Zoo `face_recognition_sface_2021dec`) | **Apache-2.0** (OpenCV Zoo LICENSE) | CASIA-WebFace / VGGFace2 / MS1M per the paper (arXiv 2205.12010) | 37.8 MB | 128 | MobileFaceNet-class. Grey area: permissive weights, research datasets. |
| **AuraFace v1** (`fal/AuraFace-v1`, `glintr100.onnx`) | **Apache-2.0** | "a commercial dataset" (fal, not named) | 254.6 MB | 512 | ResNet-100 ArcFace. fal's own blog says it trails ArcFace. Released 2024-08; no v2 found. The repo's `scrfd_10g_bnkps.onnx` is InsightFace's detector (non-commercial), not fal's. |
| **HyperFace** IR-50 (Idiap, ICLR 2025, `yakhyo/hyperface-onnx`) | **MIT** | 3.2M **synthetic** images only | 170.3 MB | 512 | Cleanest provenance. |
| buffalo_l `w600k_r50` (InsightFace, used by Immich) | **Non-commercial**; InsightFace sells commercial licenses | WebFace600K | 170.3 MB | 512 | Reference only. |
| buffalo_s `w600k_mbf` (InsightFace) | **Non-commercial**; sold commercially | WebFace600K | 13.3 MB | 512 | Reference only. |
| antelopev2 `glintr100` (InsightFace) | Non-commercial | Glint360K | 249 MB | 512 | Not measured (same arch as AuraFace, stronger data). |
| LVFace (ByteDance, ICCV 2025) | Non-commercial (repo: models for research only) | WebFace42M | ViT | 512 | Best published IJB-C (97.25 TAR@1e-5). Out. |
| EdgeFace (Idiap) | CC BY-NC-SA 4.0 on HF | WebFace | small | 512 | Out. |
| AdaFace, TopoFR, GhostFaceNets, FaceLiVTv2 (2026-04), FaceMoE (2026-06) | Non-commercial, unstated, or no weights | MS1M / WebFace | — | — | Out or unverifiable. |

Ente uses YOLO5Face-small + MobileFaceNet with its own incremental clustering (ente.com/ml); it does not state the weight licenses.

### Detection (photo → faces + 5 landmarks for alignment)

| Model | Weights license | Training data | File | Notes |
|---|---|---|---|---|
| **YuNet** (OpenCV Zoo, 2023mar; dynamic-shape re-export 2026may) | **MIT** | WIDER FACE (dataset card: CC BY-NC-ND 4.0) | 228 KB | Gives the same 5 landmarks as the InsightFace pipeline. |
| BlazeFace back camera (Google MediaPipe, ONNX by Qualcomm AI Hub) | **Apache-2.0** | Google's own data | 0.6 MB | Cleanest provenance. 256×256 input. |
| SCRFD-10G (InsightFace, buffalo_l `det_10g`) | Non-commercial | WIDER FACE | 16.5 MB | Reference only. |
| YOLOv5/8/11-face | AGPL-3.0 (Ultralytics) or unclear | WIDER FACE | — | Out. |
| WeaveFace (arXiv 2610.05865, 2026-10) | No weights found | WIDER FACE | 0.34M params | Paper only. |

Every public detector except BlazeFace is trained on WIDER FACE, so a permissive detector license is always a "weights MIT, data NC" grey area; Immich, Ente and OpenCV ship this way.

## Measured

Setup: 4-vCPU cloud container, ONNX Runtime 1.32 CPU, 4 threads, batch 1 for timing. Pipeline: YuNet → 5-point similarity alignment to the ArcFace 112×112 template → embedding → cosine. No flip test-time augmentation (what Bento would ship).

- **CALFW** (cross-age, the "children grow up" case) and **CPLFW** (cross-pose, profiles): folds 1-4, 2,400 pairs each. Accuracy uses a threshold chosen on the other folds. TAR is at 1 % false accepts.
- **Clustering**: average-linkage agglomerative clustering on cosine distance, threshold swept; best pairwise F1. Sets: LFW (423 people with ≥ 5 photos, capped at 30, plus 1,500 one-photo distractors = 6,135 faces), and all CALFW / CPLFW faces from those folds (2,853 / 2,372 faces).

| Model | ms/face | CALFW acc / TAR | CPLFW acc / TAR | Cluster F1 LFW | Cluster F1 CALFW | Cluster F1 CPLFW | Commercial |
|---|---|---|---|---|---|---|---|
| **SFace** | **8.4** | 0.911 / 0.838 | 0.884 / 0.708 | 0.992 | 0.891 | 0.770 | yes (grey: data) |
| AuraFace | 85.2 | 0.918 / 0.821 | 0.858 / 0.608 | 0.981 | 0.874 | 0.725 | yes |
| HyperFace | 28.1 | 0.876 / 0.686 | 0.822 / 0.022 | 0.474 | 0.548 | 0.025 | yes |
| buffalo_s (ref) | 9.4 | 0.929 / 0.874 | 0.918 / 0.827 | 0.995 | 0.933 | 0.852 | paid license |
| buffalo_l (ref) | 87.5 | **0.953 / 0.914** | **0.950 / 0.905** | **0.998** | **0.955** | **0.920** | paid license |

Detection on 600 random WIDER FACE val images (AP at IoU 0.5, counting only faces at least N px on the short side, which are the ones big enough to recognize):

| Detector | AP ≥ 32 px | AP ≥ 64 px | ms/image |
|---|---|---|---|
| **YuNet**, long side 640 | 0.882 | **0.916** | **8.4** |
| YuNet, long side 1280 | 0.893 | 0.904 | 20.8 |
| SCRFD-10G (ref) | **0.937** | **0.957** | 112 |
| BlazeFace back | 0.408 | 0.737 | 7.2 |

Raw numbers: `scripts/spikes/faces/results-2026-12-29.json` and `detection-results-2026-12-29.txt`.

## Findings

1. **Best commercially usable pair today: YuNet + SFace.** Together they are 38 MB and cost about 8 ms per photo plus 8 ms per face on CPU. That is about 20 minutes for 50,000 photos with two faces each on this container (one thread pool; est. from the per-item times).
2. **AuraFace is not better than SFace** despite being 7× larger and 10× slower: equal on age, worse on pose and clustering. This matches fal's own note and third-party reports.
3. **HyperFace (synthetic-only) is not ready**: its similarity scale is compressed (mean same-person cosine 0.38) and it fails on profiles.
4. **The gap to the best non-commercial model is real**: buffalo_l groups cross-age faces at F1 0.955 against 0.891 for SFace, and profiles at 0.920 against 0.770. buffalo_s gets most of that gain at SFace's size and speed. InsightFace sells commercial licenses for buffalo_l / buffalo_s / antelopev2; the price is by quote.
5. **BlazeFace is not usable for a photo library**: it misses most faces under 64 px (group photos). YuNet is the detector.
6. Clustering alone cannot reach high precision on age and pose changes with any model (recall at 99 % precision is 0.13-0.36). The UI must start with conservative clusters and make "merge these people", "not this person" and "this is X" one click each.

## Rust prototype

`apps/engine/crates/bento-faces` runs the recommended pair through ONNX Runtime, the same way the `bento-ocr` addon does (`ort` with `load-dynamic`, at most 4 threads, the engine's image allowlist with EXIF orientation). It is a prototype: not wired into the engine, not built by `scripts/build-addons.sh`, and its models are not in the manifest.

- `bento-faces <image>`: faces with box, score, landmarks and the 128-d embedding, as JSON.
- `bento-faces --cluster <folder> [--threshold 0.6] [--min-face 32]`: every face of every image, grouped into people, with per-step timings.
- Models: `face_detection_yunet_2026may.onnx` (the dynamic-shape re-export: the detector runs at the photo's own size, up to 640 px) and `face_recognition_sface_2021dec.onnx`, from `BENTO_FACES_MODELS_DIR`; the runtime from `BENTO_FACES_ONNXRUNTIME`.
- Clustering: average linkage on cosine distance, cut at 0.6, with the nearest-neighbour chain algorithm. It keeps an n × n matrix, so it suits up to about 10,000 faces (400 MB); a library-scale version must cluster incrementally (new faces join the nearest existing person, as Ente does).

Measured on the same container (release build, ONNX Runtime 1.32; with both fixes below, the LFW set went from 412 s to 168 s):

| Set | Images | Faces grouped | Total | Decode | Detect | Align + embed | Cluster |
|---|---|---|---|---|---|---|---|
| LFW clustering set (250×250) | 6,135 | 7,752 | 168 s | 4.4 s | 19.6 s | 144 s | 3.4 s |
| WIDER FACE val, 300 crowd photos (~1024 px) | 300 | 762 (884 under 32 px skipped) | 19.7 s | 1.8 s | 3.7 s | 14.2 s | 0.02 s |

- Grouping quality matches the Python measurement: pairwise F1 **0.993** on the LFW set (Python: 0.992). Embeddings agree with OpenCV's pipeline at a median cosine of 0.99; the small gap comes from the JPEG decoder and the least-squares alignment.
- About 19 ms per face and 3-12 ms per photo for detection. A 50,000-photo library with one recognizable face per photo would take about 30 minutes of background CPU (est.).
- Two fixes were needed to get there: the dynamic-shape detector (with a fixed 640×640 input, a 250×250 photo cost as much as a large one), and turning off ONNX Runtime's thread spinning (the idle detector pool was stealing cores from SFace: 30 → 19 ms per face).
- SFace through ONNX Runtime is about twice as slow as through OpenCV's own engine (8 ms). The int8 SFace in the OpenCV Zoo is a possible follow-up.

## Recommendation

- Prototype the feature with **YuNet + SFace**: permissive weights, tiny, fast, and quality close enough to buffalo_s that the product can be judged.
- Keep the model behind the existing model manifest (`space_id` per embedding), so a better model can replace it with a re-index and without data migration.
- Decide in parallel whether to ask InsightFace for a commercial quote for **buffalo_s** (same size and speed, clearly better on age and pose).
- Re-check before shipping: the SFace and YuNet training-data grey area, and whether Telegram-sourced media (inbox, imported chats) is excluded as it is for text recognition and search by meaning (`ROADMAP.md`).

## Sources

- OpenCV Zoo model cards and LICENSE files: `opencv/opencv_zoo` `models/face_detection_yunet`, `models/face_recognition_sface`.
- SFace paper: https://arxiv.org/abs/2205.12010
- AuraFace: https://huggingface.co/fal/AuraFace-v1 and https://huggingface.co/blog/isidentical/auraface
- HyperFace ONNX: https://github.com/yakhyo/hyperface-onnx (Idiap model card `Idiap/HyperFace-50k-StyleGAN`)
- InsightFace licensing: https://github.com/deepinsight/insightface and https://www.insightface.ai/
- Immich model repos (InsightFace license): https://huggingface.co/immich-app/buffalo_l
- LVFace: https://github.com/bytedance/LVFace ; FaceLiVTv2: https://arxiv.org/abs/2604.09127 ; WeaveFace: https://arxiv.org/abs/2610.05865
- WIDER FACE license: https://huggingface.co/datasets/CUHK-CSE/wider_face
- MediaPipe face detector ONNX: https://huggingface.co/Heliosoph/mediapipe-face-onnx
- Ente: https://ente.com/ml/
