FROM python:3.15-alpine@sha256:bbd1ee7fbacaa4773bb3043ab007801c98685f4b0098083e75e85b5a155e49cb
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
