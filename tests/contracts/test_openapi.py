"""The public REST contract of the distribution API (ADR 0011, item 9) must be a valid
OpenAPI document. Freshness against the code is checked by the Rust test
`openapi_document_is_up_to_date` (regenerate with `make openapi`)."""

import json
import pathlib

from openapi_spec_validator import validate

DOCUMENT = pathlib.Path(__file__).parents[2] / "docs" / "api" / "openapi.json"


def test_distribution_api_document_is_valid_openapi() -> None:
    spec = json.loads(DOCUMENT.read_text())
    validate(spec)
    assert spec["openapi"].startswith("3.1")
    assert "/fixtures" in spec["paths"]
