# Face models spike

A one-off measurement of face detectors and face-embedding models for a possible People feature. Findings are in
`docs/research/face-models-2026.md`; raw numbers are in `results-2026-12-29.json` (recognition and clustering) and
`detection-results-2026-12-29.txt`. This is not part of any test suite or local CI.

## Method

Python 3 with `onnxruntime opencv-python-headless numpy scikit-learn huggingface_hub`. Model files and datasets stay
outside the repo. The scripts read them from `/tmp/frdata/` and write crops and embeddings to `/tmp/frbench/`:

- `models/`: `yunet.onnx` and `sface.onnx` (OpenCV Zoo), `auraface.onnx` (`fal/AuraFace-v1` `glintr100.onnx`),
  `hyperface.onnx` (`yakhyo/hyperface-onnx` release `weights`), `bl_det.onnx`, `bl_rec.onnx`, `bs_rec.onnx`
  (`immich-app/buffalo_l` and `buffalo_s`, non-commercial, reference only), `blaze.onnx` + `face_detector.data`
  (`Heliosoph/mediapipe-face-onnx` `float/`).
- `lfw/`: LFW (figshare file 5976018). `calfw/`, `cplfw/`: Hugging Face datasets `marcelohaps/calfw`,
  `marcelohaps/cplfw`. `wider/`: `CUHK-CSE/wider_face` `WIDER_val.zip` and `wider_face_split.zip`.

Run in order: `crops.py` (detect with YuNet and align to 112×112), `embed.py <model>` for each of `sface buffalo_s
hyperface buffalo_l auraface`, `evaluate.py 0` (no flip; `1` adds the flipped embedding), `det_eval.py`. On a 4-vCPU
container the large models take 15-25 minutes each.
