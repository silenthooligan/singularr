FROM python:3.15-alpine@sha256:13776e2caf0d34b5e76aedb7cec8682d4912b694e2cfda15ec7391124c1d211b
WORKDIR /app
ENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1
COPY requirements.txt .
RUN pip install --disable-pip-version-check --no-cache-dir --require-hashes -r requirements.txt
COPY announces.py accounts.py providers.py server.py test_announces.py test_providers.py test_accounts.py ./
RUN python -m unittest -v test_providers test_accounts test_announces \
    && mkdir -p /var/lib/provider-feeds /run/singularr-provider-admin \
    && chown 65532:65532 /var/lib/provider-feeds && chmod 700 /var/lib/provider-feeds \
    && chown 65532:10001 /run/singularr-provider-admin && chmod 2750 /run/singularr-provider-admin \
    && touch /run/singularr-provider-admin/.volume
USER 65532:65532
ENTRYPOINT ["python", "/app/server.py"]
