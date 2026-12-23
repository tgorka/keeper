#!/usr/bin/env python3
"""Picks the same questions and documents of FiQA in Polish and in English, for the
comparison of two embedding models (`keeper-search/src/tests/across.rs`).

    python3 scripts/bilingual-questions.py <folder> <questions.json>

<folder> holds what the two sets publish, each file plain or packed (`.gz`):

    fiqa-en/corpus.jsonl, fiqa-en/queries.jsonl, and fiqa-en/test.tsv (there qrels/test.tsv)
        huggingface.co/datasets/mteb/fiqa
        at revision 5e59eeb3a7df6b85882112b747008547c21587ea
    fiqa-pl/corpus.jsonl, fiqa-pl/queries.jsonl
        huggingface.co/datasets/clarin-knext/fiqa-pl
        at revision 2e535829717f8bf9dc829b7f911cc5bbd4e6608e

The same files give the same pick every time. Their texts are other people's: neither they
nor the file this writes belongs in the repository.
"""

import argparse
import gzip
import json
import random
import sys
from pathlib import Path

QUESTIONS = 120
DOCUMENTS = 700
SEED = 27
# A shorter document says too little to be anyone's answer.
SHORTEST = 80


def opened(folder: Path, name: str):
    plain, packed = folder / name, folder / f"{name}.gz"
    if plain.exists():
        return plain.open(encoding="utf-8")
    if packed.exists():
        return gzip.open(packed, "rt", encoding="utf-8")
    sys.exit(f"missing: {plain} (or {packed.name} beside it); see --help for where it is from")


def texts(folder: Path, name: str) -> dict[str, str]:
    with opened(folder, name) as lines:
        rows = map(json.loads, lines)
        return {row["_id"]: f"{row.get('title') or ''} {row['text']}".strip() for row in rows}


def answers(folder: Path) -> dict[str, list[str]]:
    right: dict[str, list[str]] = {}
    with opened(folder, "fiqa-en/test.tsv") as lines:
        next(lines)
        for line in lines:
            question, document, score = line.split("\t")
            if int(score) > 0:
                right.setdefault(question, []).append(document)
    return right


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("folder", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()

    right = answers(args.folder)
    asked = {lang: texts(args.folder, f"fiqa-{lang}/queries.jsonl") for lang in ("pl", "en")}
    held = {lang: texts(args.folder, f"fiqa-{lang}/corpus.jsonl") for lang in ("pl", "en")}

    def good(document: str) -> bool:
        return all(len(held[lang].get(document, "")) > SHORTEST for lang in held)

    chance = random.Random(SEED)
    whole = sorted(
        question
        for question, documents in right.items()
        if all(question in asked[lang] for lang in asked) and all(map(good, documents))
    )
    questions = chance.sample(whole, QUESTIONS)
    needed = {document for question in questions for document in right[question]}
    others = sorted(d for d in held["en"] if d not in needed and good(d))
    documents = sorted(needed) + chance.sample(others, DOCUMENTS - len(needed))

    picked = {
        "questions": [
            {"pl": asked["pl"][q], "en": asked["en"][q], "right": right[q]} for q in questions
        ],
        "documents": [
            {"id": d, "pl": held["pl"][d], "en": held["en"][d]} for d in documents
        ],
    }
    args.out.write_text(json.dumps(picked, ensure_ascii=False), encoding="utf-8")
    print(f"{len(questions)} questions, {len(needed)} of {len(documents)} documents answer one")


if __name__ == "__main__":
    main()
