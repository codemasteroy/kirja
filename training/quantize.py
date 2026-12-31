"""Quantizes a GGUF file to Q4_0 the way today's model of kirja is: all weights, also the embeddings.

    python3 quantize.py F16.gguf OUT.gguf
"""

import sys

import numpy as np
from gguf import GGMLQuantizationType, GGUFReader, GGUFValueType, GGUFWriter, LlamaFileType
from gguf.quants import dequantize, quantize

Q4 = GGMLQuantizationType.Q4_0


def main(source, target):
    reader = GGUFReader(source)
    writer = GGUFWriter(target, reader.get_field("general.architecture").contents())
    for name, field in reader.fields.items():
        if name.startswith("GGUF.") or name in ("general.architecture", "general.file_type"):
            continue
        kind = field.types[0]
        inner = field.types[-1] if kind == GGUFValueType.ARRAY else None
        writer.add_key_value(name, field.contents(), kind, sub_type=inner)
    writer.add_file_type(LlamaFileType.MOSTLY_Q4_0)

    # In today's model the weights are Q4_0, and the norms and scales F32.
    kinds = {t.name: Q4 if len(t.shape) > 1 and min(t.shape) > 1 else GGMLQuantizationType.F32 for t in reader.tensors}
    for t in reader.tensors:
        shape = [int(n) for n in reversed(t.shape)]
        elements = int(np.prod(shape))
        size = elements // 32 * 18 if kinds[t.name] == Q4 else elements * 4
        writer.add_tensor_info(t.name, shape, np.dtype(np.float32), size, raw_dtype=None if size == elements * 4 else Q4)
    writer.write_header_to_file()
    writer.write_kv_data_to_file()
    writer.write_ti_data_to_file()
    for t in reader.tensors:
        shape = [int(n) for n in reversed(t.shape)]
        rows = t.data.reshape(shape[0], -1) if len(shape) > 1 else t.data.reshape(1, -1)
        # In parts, as the largest one has billions of numbers.
        parts = []
        for start in range(0, len(rows), 8192):
            part = dequantize(rows[start : start + 8192], t.tensor_type).astype(np.float32)
            parts.append(quantize(part, Q4) if kinds[t.name] == Q4 else part)
        writer.write_tensor_data(np.concatenate(parts))
    writer.close()


if __name__ == "__main__":
    main(*sys.argv[1:])
