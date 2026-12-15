"""Typed connection settings for the local infrastructure.

Values are read from environment variables, falling back to the `.env` file in the
current working directory, and finally to the defaults below (which match
`.env.example`). Precedence follows docs/adr/0002-convencoes-de-codigo.md.
"""

from functools import cached_property

from pydantic import Field, SecretStr, computed_field
from pydantic_settings import BaseSettings, SettingsConfigDict

KAFKA_TOPICS: tuple[str, ...] = (
    "match.events",
    "prices.updates",
    "markets.control",
    "bets.placed",
    "bets.decisions",
    "bets.settlements",
    "models.parameters",
    "simulator.heartbeat",
    "engine.checkpoints",
)


class InfraSettings(BaseSettings):
    """Connection parameters for every local infrastructure service."""

    model_config = SettingsConfigDict(env_file=".env", extra="ignore", frozen=True)

    infra_host: str = "localhost"

    kafka_external_port: int = Field(default=19092, gt=0, lt=65536)
    topic_partitions: int = Field(default=6, ge=1)

    postgres_port: int = Field(default=5432, gt=0, lt=65536)
    postgres_user: str = "odds"
    postgres_password: SecretStr = SecretStr("local-dev-only")
    postgres_db: str = "odds"

    valkey_port: int = Field(default=6379, gt=0, lt=65536)

    clickhouse_http_port: int = Field(default=8123, gt=0, lt=65536)
    clickhouse_user: str = "odds"
    clickhouse_password: SecretStr = SecretStr("local-dev-only")
    clickhouse_database: str = "odds"

    s3_port: int = Field(default=9000, gt=0, lt=65536)
    s3_access_key: str = "odds-local"
    s3_secret_key: SecretStr = SecretStr("local-dev-only-secret")
    s3_region: str = "us-east-1"
    s3_buckets: str = "datalake,mlflow-artifacts"

    grafana_port: int = Field(default=3000, gt=0, lt=65536)
    mlflow_port: int = Field(default=5050, gt=0, lt=65536)
    otlp_http_port: int = Field(default=4318, gt=0, lt=65536)

    @computed_field  # type: ignore[prop-decorator]
    @property
    def kafka_bootstrap_servers(self) -> str:
        return f"{self.infra_host}:{self.kafka_external_port}"

    @computed_field  # type: ignore[prop-decorator]
    @property
    def s3_endpoint_url(self) -> str:
        return f"http://{self.infra_host}:{self.s3_port}"

    @computed_field  # type: ignore[prop-decorator]
    @property
    def mlflow_tracking_uri(self) -> str:
        return f"http://{self.infra_host}:{self.mlflow_port}"

    @cached_property
    def bucket_names(self) -> tuple[str, ...]:
        return tuple(name.strip() for name in self.s3_buckets.split(",") if name.strip())

    def postgres_dsn(self) -> str:
        return (
            f"postgresql://{self.postgres_user}:{self.postgres_password.get_secret_value()}"
            f"@{self.infra_host}:{self.postgres_port}/{self.postgres_db}"
        )
