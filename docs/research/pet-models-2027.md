# Pet models, January 2027

What finds and tells apart the cats and dogs of [`design/pets.md`](../design/pets.md), how it was measured, and how to
build the one model file that nobody else publishes.

## Choice

| Step | Model | License | File | Size |
|---|---|---|---|---|
| Find cats and dogs | RF-DETR nano, COCO, 384 × 384 | Apache-2.0 | [`onnx-community/rfdetr_nano-ONNX`](https://huggingface.co/onnx-community/rfdetr_nano-ONNX) `onnx/model_uint8.onnx` at `eae21cee` | 27 MB |
| Tell one animal from another | [`AvitoTech/DINO-v2-small-for-animal-identification`](https://huggingface.co/AvitoTech/DINO-v2-small-for-animal-identification), 224 × 224, 384 values | Apache-2.0 | our export, below | 24 MB |

Left out: D-FINE nano finds too few animals and D-FINE small is as good as RF-DETR nano but slower; plain DINOv2-small
mixes animals; MegaDescriptor is not free for commercial use.

## Measurements

**A real library** (2,277 photos, one cat and one dog at home, other animals in the street; laptop CPU). Labels were set by
eye starting from the groups, so the numbers are optimistic.

- RF-DETR nano at a score of 0.6 and 64 px: 7 of 143 cat boxes and 15 of 134 dog boxes missed.
- 8-bit against the full detector, on 297 photos: 178 of 179 animals the same, nothing new, scores 0.01 lower. The 4-bit
  file loses 17 % and is out.
- 139 ms per photo to find and 33 ms per animal to embed with 4 threads.
- Grouping with the product's numbers (join 0.35, merge 0.40): 133 of the cat's and 117 of the dog's photos in one group
  each, with no other animal inside. What is left of them lies at 0.38 to 0.57 of its group; the closest other animal at 0.49.
- Every group of a street animal was photographed on 1 or 2 days. Hence "3 different days" to be listed.

**Look-alike dogs** ([MPDD](https://data.mendeley.com/datasets/v5j6m8dzhv), 1,657 photos of 191 dogs taken in the same few
places, which makes them look more alike than in two different homes):

| Cut | Pairs of different dogs that would share a group |
|---|---|
| 0.30 | 1.9 % |
| 0.35 | 3.9 % |
| 0.40 | 6.6 % |
| 0.45 | 10.6 % |
| 0.50 | 15.4 % |

With both dogs of the most alike pairs named, a new photo goes to the right one 87 % of the time. Leaving undecided what
wins by 0.03 or less asks about 15 % and lowers the mistakes to 7 %.

Not measured: look-alike cats, and two real look-alike pets of one home over years.

## Preprocessing

- Detector: the whole preview resized to 384 × 384 (bilinear, proportions not kept), RGB, ImageNet mean and deviation.
  Outputs `logits` and `pred_boxes` (center x, center y, width, height, fractions). Class 17 is cat and 18 is dog; the
  score is the sigmoid. Boxes of the same place are kept once (intersection over union ≥ 0.5, or one 85 % inside the other;
  cat and dog together).
- Identifier: the box with a margin of 5 % of its longer side, shorter side to 256 (bicubic), the center 224 × 224, same
  mean and deviation. Output `e`, unit length.

## Building the identifier

With Python 3.12, torch, transformers, onnx and onnxruntime:

```python
import torch
from onnxruntime.quantization import QuantType, quantize_dynamic
from transformers import AutoModel

NAME = "AvitoTech/DINO-v2-small-for-animal-identification"


class Identifier(torch.nn.Module):
    def __init__(self):
        super().__init__()
        self.model = AutoModel.from_pretrained(NAME, attn_implementation="eager").eval()

    def forward(self, x):
        return torch.nn.functional.normalize(self.model(pixel_values=x).last_hidden_state[:, 0], dim=1)


torch.onnx.export(Identifier().eval(), (torch.randn(1, 3, 224, 224),), "pet.onnx", input_names=["x"],
                  output_names=["e"], opset_version=17, dynamo=False)
quantize_dynamic("pet.onnx", "pet_identification_dinov2s_uint8.onnx", weight_type=QuantType.QUInt8,
                 op_types_to_quantize=["MatMul", "Gemm"])
```

The file is an asset of the prerelease `models-pets-1` of this repository, pinned by SHA-256 in `scripts/build-addons.sh`.
