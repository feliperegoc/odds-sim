"""Object storage bootstrap: makes sure the configured S3 buckets exist."""

import logging
from typing import Any

import boto3
from botocore.config import Config
from botocore.exceptions import ClientError

from infra_tools.settings import InfraSettings

logger = logging.getLogger(__name__)


def s3_client(settings: InfraSettings) -> Any:
    """Builds an S3 client for the local S3-compatible store (path-style addressing)."""
    return boto3.client(
        "s3",
        endpoint_url=settings.s3_endpoint_url,
        aws_access_key_id=settings.s3_access_key,
        aws_secret_access_key=settings.s3_secret_key.get_secret_value(),
        region_name=settings.s3_region,
        config=Config(s3={"addressing_style": "path"}, retries={"max_attempts": 5}),
    )


def ensure_buckets(settings: InfraSettings, client: Any | None = None) -> list[str]:
    """Creates every bucket listed in settings that does not exist yet.

    Returns the names of the buckets that were created.
    """
    s3 = client or s3_client(settings)
    existing = {bucket["Name"] for bucket in s3.list_buckets().get("Buckets", [])}
    created: list[str] = []
    for name in settings.bucket_names:
        if name in existing:
            continue
        try:
            s3.create_bucket(Bucket=name)
        except ClientError as error:
            code = error.response.get("Error", {}).get("Code")
            if code not in {"BucketAlreadyOwnedByYou", "BucketAlreadyExists"}:
                raise
        created.append(name)
    return created


def main() -> None:
    logging.basicConfig(level=logging.INFO, format="%(message)s")
    settings = InfraSettings()
    created = ensure_buckets(settings)
    for name in settings.bucket_names:
        logger.info("bucket %s: %s", name, "created" if name in created else "exists")


if __name__ == "__main__":
    main()
