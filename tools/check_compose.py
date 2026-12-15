"""Check the standard Compose installation without starting containers."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import sys
import time
import uuid
from urllib.parse import urlsplit

# Only this host reaches the workspace: a sign-in proxy in front of it carries the edge token.
WORKSPACE_PORTS = [("127.0.0.1", "7300", 3000)]


def workspace_ports(cfg):
    """The workspace's published ports in `docker compose config --format json` output."""
    return [(p.get("host_ip"), str(p.get("published")), p.get("target"))
            for p in cfg["services"]["singularr"].get("ports", [])]


def published_only():
    """`--published`: only the rule above, on a configuration read from stdin."""
    ports = workspace_ports(json.load(sys.stdin))
    if ports != WORKSPACE_PORTS:
        sys.exit(f"the workspace is published as {ports}, not {WORKSPACE_PORTS} alone")
    print("The workspace is published on 127.0.0.1:7300 alone")


def backups_volume(cfg):
    """What breaks the backups rule in `docker compose config --format json` output, or None.
    `singularrd backup` writes to /backups on a read-only root: the workspace mounts the project's
    own volume `backups` there. The portal mounts neither the backups nor the data folder."""
    if not any(m.get("type") == "volume" and m.get("source") == "backups" and m.get("target") == "/backups"
               for m in cfg["services"]["singularr"].get("volumes", [])):
        return "the workspace mounts no volume backups at /backups"
    volume = cfg.get("volumes", {}).get("backups") or {}
    if volume.get("name") != f"{cfg['name']}_backups" or volume.get("external"):
        return f"the volume backups is not the project's own: {volume}"
    # By where it goes and by what it is: the backups or data volume mounted anywhere counts.
    portal = cfg["services"].get("requests", {}).get("volumes", [])
    if any(v.get("target") in ("/backups", "/data")
           or (v.get("type") == "volume" and v.get("source") in ("backups", "data"))
           for v in portal):
        return "the portal mounts the backups or the data folder"
    return None


def backups_only():
    """`--backups`: only the backups rule, on a configuration read from stdin."""
    broken = backups_volume(json.load(sys.stdin))
    if broken:
        sys.exit(broken)
    print("Backups go to the project's volume at /backups, which the portal does not mount")


def smoke_vpn(source, folder, env):
    # Exercise the shipped gateway with no tunnel, no credentials and no external network.
    name = "singularr-vpn-check-" + uuid.uuid4().hex[:12]
    shutil.copytree(source / "deploy/acquisition-vpn", folder / "deploy/acquisition-vpn")
    (folder / "instance").mkdir()
    shutil.copyfile(source / "deploy/acquisition-vpn/feeds.map.example",folder / "instance/acquisition-feeds.map")
    (folder / "isolated.yml").write_text("services:\n  acquisition-feeds:\n    network_mode: none\n    depends_on: !reset {}\n")
    cmd=["docker","compose","-p",name,"-f","docker-compose.yml","-f","compose.acquisition-vpn.yml","-f","isolated.yml"]
    try:
        subprocess.run([*cmd,"run","--no-deps","-d","--name",name,"acquisition-feeds"],cwd=folder,env=env,check=True,stdout=subprocess.DEVNULL)
        def fetch(path):
            return subprocess.run(["docker","exec",name,"wget","-S","-O","/dev/null","http://127.0.0.1:8787"+path],
                                  capture_output=True,text=True).stderr
        for _ in range(30):
            if "503 Service" in fetch("/feeds/usenet?t=caps"): break
            time.sleep(0.3)
        else: raise AssertionError("A feed must return 503 without the VPN")
        assert "404 Not Found" in fetch("/feeds/unlisted?t=caps")
        assert "400 Bad Request" in fetch("/feeds/usenet?t=unrecognized")
        assert "503 Service" in fetch("/feeds/usenet?t=caps&apikey=fixture-check-key")
        held = subprocess.run(
            ["docker", "exec", "-i", name, "timeout", "2", "sh", "-s", "--", "echo", "CLIENT_STARTED"],
            input=(source / "deploy/acquisition-vpn/wait-for-vpn.sh").read_text(),
            capture_output=True, text=True,
        )
        assert held.returncode and "CLIENT_STARTED" not in held.stdout
        logs=subprocess.run(["docker","logs",name],capture_output=True,text=True,check=True)
        assert "fixture-check-key" not in logs.stdout + logs.stderr
    finally:
        subprocess.run(["docker","rm","-f",name],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        subprocess.run([*cmd,"down"],cwd=folder,env=env,stdout=subprocess.DEVNULL,check=True)
    print("Optional feed gateway fails closed without a VPN and rejects unknown routes and operations")


def main():
    source = Path(__file__).resolve().parents[1]
    example = (source / ".env.example").read_text(encoding="utf-8").splitlines()
    assert "PLEX_URL=" in example and "PLEX_TOKEN=" in example, "Fresh owners can configure Plex in Setup"
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        shutil.copyfile(source / "docker-compose.yml", folder / "docker-compose.yml")
        shutil.copyfile(source / "compose.acquisition-vpn.yml", folder / "compose.acquisition-vpn.yml")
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
            assert not {"acquisition-vpn", "acquisition-feeds"}.intersection(cfg["services"])
            services = cfg["services"]
            published = workspace_ports(cfg)
            assert published == WORKSPACE_PORTS, published
            app = services["singularr"]["environment"]
            portal = services["requests"]["environment"]
            assert app["SINGULARR_CONNECTION_KEY"] == "a" * 64
            assert "SINGULARR_CONNECTION_KEY" not in portal
            assert all(v.get("target") != "/data" for v in services["requests"].get("volumes", []))
            broken = backups_volume(cfg)
            assert broken is None, broken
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
        cfg=json.loads(subprocess.check_output(["docker", "compose", "-f", "docker-compose.yml",
            "-f", "compose.acquisition-vpn.yml", "--profile", "requests", "config", "--format", "json"], cwd=folder, env=env))
        services=cfg["services"]
        vpn,feeds=services["acquisition-vpn"],services["acquisition-feeds"]
        assert feeds["network_mode"]=="service:acquisition-vpn"
        assert feeds["depends_on"]["acquisition-vpn"]["condition"]=="service_healthy"
        assert feeds["depends_on"]["acquisition-vpn"]["restart"]
        assert services["singularr"]["networks"]["default"]["gw_priority"]==1
        assert set(services["singularr"]["networks"])=={"default","acquisition"}
        assert set(vpn["networks"])=={"acquisition"}
        assert not vpn.get("ports") and not feeds.get("ports")
        assert all("acquisition" not in services[name]["networks"] for name in ("db","meilisearch","requests"))
        mounts={m["target"]:m for m in vpn["volumes"] + feeds["volumes"]}
        assert mounts["/gluetun/wireguard/wg0.conf"]["read_only"]
        assert mounts["/etc/nginx/feeds.map"]["read_only"]
        assert all(m["bind"].get("create_host_path") is False or "create_host_path" not in m["bind"] for m in mounts.values())
        assert "VPN_DNS" in feeds["command"][0]
        if "--smoke-vpn" in sys.argv:
            smoke_vpn(source,folder,env)
    print("Default package and opt-in acquisition VPN networking verified")


if __name__ == "__main__":
    if sys.argv[1:] == ["--published"]:
        published_only()
    elif sys.argv[1:] == ["--backups"]:
        backups_only()
    else:
        main()
