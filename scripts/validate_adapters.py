#!/usr/bin/env python3
"""Validate minimum source package metadata for a Pongate adapter contribution."""

from __future__ import annotations

import re
import sys
import tomllib
from pathlib import Path


def validate(directory: Path) -> list[str]:
    errors: list[str] = []
    manifest_path = directory / "pongate-adapter.toml"
    readme_path = directory / "README.md"
    if not directory.is_dir():
        return [f"adapter directory does not exist: {directory}"]
    if not manifest_path.is_file():
        errors.append(f"missing {manifest_path}")
    if not readme_path.is_file():
        errors.append(f"missing {readme_path}")
    if errors:
        return errors

    try:
        with manifest_path.open("rb") as stream:
            manifest = tomllib.load(stream)
    except (OSError, tomllib.TOMLDecodeError) as error:
        return [f"invalid adapter manifest {manifest_path}: {error}"]

    adapter = manifest.get("adapter")
    provides = manifest.get("provides")
    if not isinstance(adapter, dict):
        errors.append("manifest must define an [adapter] table")
        adapter = {}
    for key in ("name", "version", "description", "pongate", "native"):
        value = adapter.get(key)
        if not isinstance(value, str) or not value.strip():
            errors.append(f"[adapter].{key} must be a non-empty string")
    name = adapter.get("name", "")
    if isinstance(name, str) and name and (len(name) > 64 or not re.fullmatch(r"[a-z][a-z0-9_-]*", name)):
        errors.append("[adapter].name must be at most 64 characters and start with a lowercase letter, followed by lowercase letters, digits, '_' or '-'")
    native = adapter.get("native", "")
    if isinstance(native, str) and native and (Path(native).name != native or "/" in native or "\\" in native or native in {".", ".."}):
        errors.append("[adapter].native must be a portable executable filename, not a path")
    version = adapter.get("version", "")
    semver = r"(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
    if isinstance(version, str) and version and not re.fullmatch(semver, version):
        errors.append("[adapter].version must be a SemVer version such as 1.2.3")
    if isinstance(provides, dict):
        tags = provides.get("tags", [])
        drivers = provides.get("drivers", [])
        if not isinstance(tags, list) or not all(isinstance(item, str) and item for item in tags):
            errors.append("[provides].tags must be an array of non-empty strings")
        if not isinstance(drivers, list) or not all(isinstance(item, str) and item for item in drivers):
            errors.append("[provides].drivers must be an array of non-empty strings")
        if not tags and not drivers:
            errors.append("[provides] must declare at least one tag or driver")
    else:
        errors.append("manifest must define a [provides] table")

    permissions = manifest.get("permissions", {})
    if not isinstance(permissions, dict):
        errors.append("[permissions] must be a table")
    else:
        for key in ("net", "secrets", "db"):
            values = permissions.get(key, [])
            if not isinstance(values, list) or not all(isinstance(item, str) and item.strip() for item in values):
                errors.append(f"[permissions].{key} must be an array of non-empty strings")
            elif key in {"net", "db"}:
                for rule in values:
                    host, separator, port = rule.rpartition(":")
                    wildcard_host = host.startswith("*.") and host.count("*") == 1
                    host_name = host[2:] if wildcard_host else host
                    host_valid = bool(host_name) and all(
                        label and len(label) <= 63 and re.fullmatch(r"[A-Za-z0-9-]+", label) and not label.startswith("-") and not label.endswith("-")
                        for label in host_name.split(".")
                    )
                    port_valid = port == "*" or (port.isdecimal() and 1 <= int(port) <= 65535)
                    if not separator or not host_valid or "*" in host and not wildcard_host or not port_valid:
                        errors.append(f"[permissions].{key} destination {rule!r} must use host:port")

    config = manifest.get("config", {})
    if not isinstance(config, dict):
        errors.append("[config] must be a table")
    else:
        for key, field in config.items():
            if not isinstance(key, str) or not key or not isinstance(field, dict):
                errors.append("each [config.<name>] entry must be a table with a non-empty name")
            elif field.get("type", "string") not in {"string", "integer", "boolean"}:
                errors.append(f"[config.{key}].type must be string, integer, or boolean")
            elif "required" in field and not isinstance(field["required"], bool):
                errors.append(f"[config.{key}].required must be a boolean")
            elif field.get("default") is not None and not isinstance(field["default"], str):
                errors.append(f"[config.{key}].default must be a string")
            elif "description" in field and not isinstance(field["description"], str):
                errors.append(f"[config.{key}].description must be a string")

    if isinstance(provides, dict):
        for kind in ("tags", "drivers"):
            entries = provides.get(kind, [])
            if isinstance(entries, list):
                for entry in entries:
                    if isinstance(entry, str) and not re.fullmatch(r"[a-z][a-z0-9_-]{0,63}", entry):
                        errors.append(f"[provides].{kind} entry {entry!r} must use a lowercase portable name")
        drivers = provides.get("drivers", [])
        if isinstance(drivers, list):
            for driver in drivers:
                if isinstance(driver, str) and not (directory / "drivers" / f"{driver}.toml").is_file():
                    errors.append(f"declared driver file is missing: drivers/{driver}.toml")

    readme = readme_path.read_text(encoding="utf-8")
    if len(readme.strip()) < 100:
        errors.append("README.md must include practical adapter documentation")
    if (directory / "Cargo.toml").is_file() and not (directory / "Cargo.lock").is_file():
        errors.append("Rust adapter contributions must commit Cargo.lock for reproducible CI")
    return errors


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("usage: validate_adapters.py ADAPTER_DIRECTORY", file=sys.stderr)
        return 2
    errors = validate(Path(argv[1]))
    if errors:
        for error in errors:
            print(f"::error::{error}", file=sys.stderr)
        return 1
    print(f"Adapter metadata is valid: {argv[1]}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
