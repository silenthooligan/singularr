"""Check the standard Compose installation without starting containers."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.parse import urlsplit


def main():
    source = Path(__file__).resolve().parents[1]
    example = (source / ".env.example").read_text(encoding="utf-8").splitlines()
    assert "PLEX_URL=" in example and "PLEX_TOKEN=" in example, "Fresh owners can configure Plex in Setup"
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        shutil.copyfile(source / "docker-compose.yml", folder / "docker-compose.yml")
        (folder / ".env").write_text(
            "POSTGRES_PASSWORD=packagecheck\nMEILI_MASTER_KEY=package-check-key-12345678\n"
            "SINGULARR_REQUESTS_DB_PASSWORD=portalcheck\n"
            f"SINGULARR_CONNECTION_KEY={'a' * 64}\n", encoding="utf-8")
        env = {**os.environ, "DATABASE_URL": "unused", "SINGULARR_SEARCH_URL": "unused",
               "SINGULARR_SEARCH_KEY": "unused", "SINGULARR_SEARCH_PREFIX": "unused",
               "SINGULARR_REQUESTS_DATABASE_URL": "unused"}
        for project in ("singularr-check-a", "singularr-check-b"):
            output = subprocess.check_output(
                ["docker", "compose", "-p", project, "--profile", "requests",
                 "config", "--format", "json"], cwd=folder, env=env)
            cfg = json.loads(output)
            services = cfg["services"]
            app = services["singularr"]["environment"]
            portal = services["requests"]["environment"]
            assert app["SINGULARR_CONNECTION_KEY"] == "a" * 64
            assert "SINGULARR_CONNECTION_KEY" not in portal
            assert all(v.get("target") != "/data" for v in services["requests"].get("volumes", []))
            for dsn in (app["DATABASE_URL"], portal["SINGULARR_REQUESTS_DATABASE_URL"]):
                url = urlsplit(dsn)
                assert (url.hostname, url.port, url.path) == ("db", 5432, "/singularr")
            assert urlsplit(app["DATABASE_URL"]).username != urlsplit(portal["SINGULARR_REQUESTS_DATABASE_URL"]).username
            assert app["SINGULARR_SEARCH_URL"] == "http://meilisearch:7700"
            assert app["SINGULARR_SEARCH_KEY"] == services["meilisearch"]["environment"]["MEILI_MASTER_KEY"]
            assert app["SINGULARR_SEARCH_PREFIX"] == "singularr_"
            assert "SINGULARR_SEARCH_KEY" not in portal
            for service, volume in (("db", "db"), ("meilisearch", "search")):
                assert not services[service].get("ports")
                assert any(m["type"] == "volume" and m["source"] == volume for m in services[service]["volumes"])
                assert cfg["volumes"][volume]["name"] == f"{project}_{volume}"
                assert not cfg["volumes"][volume].get("external")
            assert cfg["networks"]["default"]["name"] == f"{project}_default"
    print("Standard Compose package verified for two independent installations")


if __name__ == "__main__":
    main()
