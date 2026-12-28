# DuckDB 2.0.0 is the version sqlMate bundles (the duckdb crate 1.20000.1 encodes DuckDB 2.0.0),
# so the app opens sales_2026.duckdb exactly as it was written. Change both together.
FROM python:3.12-slim
RUN pip install --no-cache-dir --disable-pip-version-check --root-user-action=ignore duckdb==2.0.0
