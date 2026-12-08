#!/usr/bin/env python3
"""Validate interface.json and resource/**/pipeline/**/*.json against official MAA schemas."""

from __future__ import annotations

import glob
import json
from pathlib import Path
import sys

import jsonschema
from jsonschema import validators


ROOT = Path(__file__).resolve().parent.parent
SCHEMAS_DIR = ROOT / "schemas"


def load_json(path: Path) -> dict:
    with path.open("r", encoding="utf-8") as fh:
        return json.load(fh)


def make_validator(schema_path: Path):
    schema = load_json(schema_path)
    cls = validators.validator_for(schema)
    cls.check_schema(schema)

    # Support both modern jsonschema (>= 4.18, referencing.Registry) and older RefResolver.
    try:
        from referencing import Registry, Resource

        def retrieve(uri: str) -> Resource:
            candidate = SCHEMAS_DIR / Path(uri).name
            if not candidate.is_file():
                raise FileNotFoundError(f"Schema reference not found: {uri}")
            return Resource.from_contents(load_json(candidate))

        base_uri = schema_path.resolve().as_uri()
        schema_with_id = dict(schema)
        schema_with_id.setdefault("$id", base_uri)
        registry = Registry(retrieve=retrieve)
        for peer in SCHEMAS_DIR.glob("*.schema.json"):
            peer_uri = peer.resolve().as_uri()
            registry = registry.with_resource(
                peer_uri, Resource.from_contents(load_json(peer))
            )
        return cls(schema_with_id, registry=registry)
    except ImportError:
        store = {}
        for peer in SCHEMAS_DIR.glob("*.schema.json"):
            doc = load_json(peer)
            store[peer.resolve().as_uri()] = doc
            store[f"/{peer.name}"] = doc
            store[f"./{peer.name}"] = doc
            store[peer.name] = doc
        resolver = jsonschema.RefResolver(
            base_uri=schema_path.resolve().as_uri(),
            referrer=schema,
            store=store,
        )
        return cls(schema, resolver=resolver)


def validate_file(validator, target: Path) -> None:
    instance = load_json(target)
    errors = sorted(validator.iter_errors(instance), key=lambda e: list(e.path))
    if errors:
        rel = target.relative_to(ROOT)
        print(f"Schema validation failed for {rel}:", file=sys.stderr)
        for err in errors[:10]:
            loc = ".".join(str(p) for p in err.path) or "<root>"
            print(f"  - {loc}: {err.message}", file=sys.stderr)
        raise SystemExit(1)


def main() -> None:
    iface_validator = make_validator(SCHEMAS_DIR / "interface.schema.json")
    iface_path = ROOT / "interface.json"
    validate_file(iface_validator, iface_path)
    print(f"OK: {iface_path.relative_to(ROOT)}")

    pipe_validator = make_validator(SCHEMAS_DIR / "pipeline.schema.json")
    pipelines = sorted(
        Path(p) for p in glob.glob(str(ROOT / "resource/**/pipeline/**/*.json"), recursive=True)
    )
    if not pipelines:
        print("Warning: no pipeline JSON files found under resource/**/pipeline/**", file=sys.stderr)
    for pipe_path in pipelines:
        validate_file(pipe_validator, pipe_path)
        print(f"OK: {pipe_path.relative_to(ROOT)}")

    print("All MAA ProjectInterface & Pipeline JSON schemas validated successfully.")


if __name__ == "__main__":
    main()
