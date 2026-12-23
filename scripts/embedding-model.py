#!/usr/bin/env python3
"""An embedding model as a child process, to compare it with keeper's own
(`keeper-search/src/tests/across.rs`, KEEPER_OTHER_MODEL). Nothing of keeper ships it.

    python3 scripts/embedding-model.py <folder> [--onnx onnx/model.onnx]

<folder> is a model as sentence-transformers publishes it: `tokenizer.json`, the ONNX file and
`config_sentence_transformers.json`, whose prompts are what stands before a question and a passage.
It needs the packages `numpy`, `onnxruntime` and `tokenizers`.

It writes one line of JSON when it is ready, `{"profile": …, "dimensions": …}`, and then answers
every line `{"kind": "query" | "passage", "text": …}` with one: `{"vector": […]}`, of length 1.
Whatever speaks these lines can be compared the same way.
"""

import argparse
import json
import sys
from pathlib import Path


def present(path: Path) -> Path:
    if not path.exists():
        sys.exit(f"missing: {path}")
    return path


def prompts(folder: Path) -> dict[str, str]:
    config = json.loads(present(folder / "config_sentence_transformers.json").read_text("utf-8"))
    held = config.get("prompts") or {}
    passage = held.get("document", held.get("passage", ""))
    return {"query": held.get("query", ""), "passage": passage}


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("folder", type=Path)
    parser.add_argument("--onnx", default="onnx/model.onnx", help="the ONNX file in the folder")
    parser.add_argument("--tokens", type=int, default=2048, help="the most of one text")
    # As many as keeper gives its own model.
    parser.add_argument("--threads", type=int, default=3)
    args = parser.parse_args()

    import numpy as np
    import onnxruntime as ort
    from tokenizers import Tokenizer

    before = prompts(args.folder)
    tokenizer = Tokenizer.from_file(str(present(args.folder / "tokenizer.json")))
    tokenizer.no_padding()
    tokenizer.enable_truncation(args.tokens)
    options = ort.SessionOptions()
    options.intra_op_num_threads = args.threads
    options.inter_op_num_threads = 1
    session = ort.InferenceSession(
        str(present(args.folder / args.onnx)), options, providers=["CPUExecutionProvider"]
    )
    pooled = "sentence_embedding" in [output.name for output in session.get_outputs()]

    def empty(shape: list) -> "np.ndarray":
        """What a model of more than text is given where there is only text."""
        return np.zeros((0, *[size for size in shape[1:] if isinstance(size, int)]), np.float32)

    def embedded(kind: str, text: str) -> "np.ndarray":
        encoding = tokenizer.encode(before[kind] + text)
        ids = np.array([encoding.ids], dtype=np.int64)
        known = {
            "input_ids": ids,
            "attention_mask": np.ones_like(ids),
            "token_type_ids": np.zeros_like(ids),
        }
        feed = {
            given.name: known[given.name] if given.name in known else empty(given.shape)
            for given in session.get_inputs()
        }
        if pooled:
            vector = session.run(["sentence_embedding"], feed)[0][0]
        else:
            vector = session.run(["last_hidden_state"], feed)[0][0].mean(0)
        return vector / np.linalg.norm(vector)

    def say(answer: dict) -> None:
        print(json.dumps(answer), flush=True)

    width = len(embedded("query", "a few plain words"))
    say({"profile": f"{args.folder.name}/{Path(args.onnx).stem}", "dimensions": width})
    for line in sys.stdin:
        asked = json.loads(line)
        say({"vector": [round(float(v), 6) for v in embedded(asked["kind"], asked["text"])]})


if __name__ == "__main__":
    main()
