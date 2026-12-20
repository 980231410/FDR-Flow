"""Generate the 48 kHz streaming graphs from the unmodified upstream ONNX archives.

Offline maintainer tool only. Python 3.12, numpy, onnx 1.18.0, onnxruntime.
Run with the directory containing the pinned standard DeepFilterNet archive. The
original graphs use a time axis, left padding and implicit zero GRU states.
Replace only those sequence boundaries with explicit state input and output.
Check every frame against a single forward pass of the original three graphs.
"""
import argparse
import hashlib
import math
import tarfile
from pathlib import Path

import numpy as np
import onnx
import onnxruntime as ort
from onnx import helper as h, TensorProto as T

SOURCES = {
    "DeepFilterNet3": "c94d91f70911001c946e0fabb4aa9adc37045f45a03b56008cb0c8244cb63616",
}
# Channels, number of previous frames, and bins for the causal convolutions.
CONTEXT = {
    "enc:feat_erb": [1, 2, 32],
    "enc:feat_spec": [2, 2, 96],
    "enc:e0": [64, 1, 32],
    "enc:e1": [64, 1, 16],
    "enc:e2": [64, 1, 8],
    "enc:c0": [64, 1, 96],
    "erb_dec:/Add_output_0": [64, 1, 8],
    "erb_dec:/Add_3_output_0": [64, 1, 32],
    "df_dec:c0": [64, 4, 96],
}
WIRES = {"feat_erb", "feat_spec", "e0", "e1", "e2", "e3", "emb", "c0",
         "lsnr", "m", "coefs", ""}


def f32(name, shape):
    return h.make_tensor_value_info(name, T.FLOAT, shape)


def convert(parts):
    nodes, params, sizes, writes = [], [], [], []

    def ivec(name, values):
        params.append(h.make_tensor(name, T.INT64, [len(values)], values))
        return name

    def state(shape, output):
        index = "cache_" + str(len(sizes))
        sizes.append(math.prod(shape))
        flat = index + "_flat"
        writes.append(h.make_node("Reshape", [output, ivec(index + "_n", [-1])], [flat]))
        nodes.append(h.make_node("Reshape", [index, ivec(index + "_shape", shape)], [index + "_in"]))
        return index + "_in"

    for part, raw in parts.items():
        source = onnx.load_from_string(raw)
        assert source.opset_import[0].version == 12

        def prefix(name):
            return name if name in WIRES else part + "/" + name

        for initializer in source.graph.initializer:
            initializer.name = prefix(initializer.name)
            params.append(initializer)
        for node in source.graph.node:
            key = part + ":" + node.input[0] if node.input else ""
            node.name = part + "/" + node.name
            node.input[:] = [prefix(i) for i in node.input]
            node.output[:] = [prefix(o) for o in node.output]
            if node.op_type == "Pad":
                channels, frames, bins = CONTEXT[key]
                y = node.output[0]
                ctx = state([1, channels, frames, bins], y + "_next")
                nodes.append(h.make_node("Concat", [ctx, node.input[0]], [y], axis=2))
                nodes.append(h.make_node("Slice", [
                    y, ivec(y + "_begin", [1]), ivec(y + "_end", [frames + 1]),
                    ivec(y + "_axis", [2])], [y + "_next"]))
                continue
            if node.op_type == "GRU":
                hidden = next(a.i for a in node.attribute if a.name == "hidden_size")
                node.input[5] = state([1, 1, hidden], node.output[1])
            nodes.append(node)
    caches = ["cache_" + str(i) for i in range(len(sizes))]
    nodes.insert(0, h.make_node("Split", ["state"], caches, split=sizes, axis=0))
    nodes.extend(writes)
    nodes.append(h.make_node("Concat", [c + "_flat" for c in caches], ["next_state"], axis=0))
    inputs = [f32("feat_erb", [1, 1, 1, 32]), f32("feat_spec", [1, 2, 1, 96]),
              f32("state", [sum(sizes)])]
    outputs = [f32("m", [1, 1, 1, 32]), f32("coefs", [1, 1, 96, 10]),
               f32("lsnr", [1, 1, 1]), f32("next_state", [sum(sizes)])]
    used = {v.name for v in outputs}
    kept = []
    for node in reversed(nodes):
        if used.intersection(node.output):
            kept.append(node)
            used.update(node.input)
    graph = h.make_graph(list(reversed(kept)), "FDR Flow / DeepFilterNet3", inputs, outputs,
                         [p for p in params if p.name in used])
    model = h.make_model(graph, opset_imports=[h.make_opsetid("", 12)], ir_version=8,
                         producer_name="FDR Flow")
    onnx.checker.check_model(model)
    return model.SerializeToString(deterministic=True), sum(sizes)


def validate(graphs, binary, size):
    opts = ort.SessionOptions()
    opts.intra_op_num_threads = opts.inter_op_num_threads = 1
    opts.log_severity_level = 3

    def session(data):
        return ort.InferenceSession(data, opts, providers=["CPUExecutionProvider"])

    rng = np.random.default_rng(121)
    n = 201
    features = {"feat_erb": rng.normal(size=(1, 1, n, 32)).astype("float32"),
                "feat_spec": rng.normal(size=(1, 2, n, 96)).astype("float32")}
    expected = dict(features)
    for data in graphs.values():
        original = session(data)
        result = original.run(None, {v.name: expected[v.name] for v in original.get_inputs()})
        expected.update(zip((v.name for v in original.get_outputs()), result))
    stream = session(binary)
    cache = np.zeros(size, dtype=np.float32)
    series = [[], [], []]
    for i in range(n):
        x = {k: v[:, :, i:i+1, :] for k, v in features.items()}
        *results, cache = stream.run(None, {**x, "state": cache})
        for col, row in zip(series, results):
            col.append(row)
    for name, axis, col in zip(("m", "coefs", "lsnr"), (2, 1, 1), series):
        actual = np.concatenate(col, axis=axis)
        diff = np.abs(actual - expected[name])
        print(name, "max abs", np.max(diff), "mean abs", np.mean(diff))
        np.testing.assert_allclose(actual, expected[name], atol=1e-4, rtol=1e-4)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("input", type=Path)
    cli.add_argument("--out", type=Path, default=Path("assets/audio/Model"))
    args = cli.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    for name, sha in SOURCES.items():
        archive = args.input / (name + "_onnx.tar.gz")
        if hashlib.sha256(archive.read_bytes()).hexdigest() != sha:
            raise ValueError(f"unexpected model digest {name}")
        with tarfile.open(archive, "r:gz") as source:
            graphs = {k: source.extractfile("tmp/export/" + k + ".onnx").read()
                      for k in ("enc", "erb_dec", "df_dec")}
        binary, size = convert(graphs)
        validate(graphs, binary, size)
        print(name, "state", size, "sha256", hashlib.sha256(binary).hexdigest())
        (args.out / (name + ".onnx")).write_bytes(binary)


if __name__ == "__main__":
    main()
