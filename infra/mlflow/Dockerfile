# MLflow tracking server and model registry for odds-sim (phase 3).
# Backend store: PostgreSQL database `mlflow`; artifacts: S3 bucket on the object store,
# proxied by the server (clients need no S3 credentials).
# The base image is multi-arch, so this builds natively on linux/amd64 and linux/arm64.
FROM python:3.12.16-slim-trixie

ARG MLFLOW_VERSION=3.18.1
ARG PSYCOPG2_VERSION=2.9.13
ARG BOTO3_VERSION=1.44.22

ENV PIP_NO_CACHE_DIR=1 PIP_DISABLE_PIP_VERSION_CHECK=1 PYTHONUNBUFFERED=1
RUN pip install "mlflow==${MLFLOW_VERSION}" "psycopg2-binary==${PSYCOPG2_VERSION}" "boto3==${BOTO3_VERSION}" \
    && useradd --create-home --uid 10001 mlflow
USER mlflow
EXPOSE 5000
HEALTHCHECK --interval=5s --timeout=3s --retries=30 \
  CMD python -c "import urllib.request; urllib.request.urlopen('http://localhost:5000/health')"
ENTRYPOINT ["mlflow", "server", "--host", "0.0.0.0", "--port", "5000"]
