"""Prepare an owner-only Singularr migration preview offline. No network access."""
import argparse
import datetime
import json
import os
from pathlib import Path


def number(value, maximum=2**63 - 1, minimum=0):
    if type(value) is not int or not minimum <= value <= maximum:
        raise ValueError("Invalid number")
    return value


def read(path):
    def unique(items):
        result = dict(items)
        if len(items) != len(result):
            raise ValueError("Duplicate field")
        return result
    with path.open(encoding="utf-8-sig") as stream:
        return json.load(stream, object_pairs_hook=unique)


def read_members(paths):
    pages = set()
    rows = []
    expected = None
    for path in paths:
        data = read(path)
        if isinstance(data, list):
            if len(paths) != 1:
                raise ValueError("Expected one combined list or numbered pages")
            rows = data
        else:
            page = data["pageInfo"]
            bounds = number(page["pages"], minimum=1), number(page["results"], 10000, 1)
            index = number(page["page"], bounds[0], 1)
            if (expected and bounds != expected) or index in pages or not isinstance(data["results"], list):
                raise ValueError("Inconsistent pages")
            expected = bounds
            pages.add(index)
            rows.extend(data["results"])
    if expected and expected != (len(pages), len(rows)):
        raise ValueError("Missing page")
    if not 1 <= len(rows) <= 10000:
        raise ValueError("Missing or oversized list")
    return rows


def prepare(args):
    root = read(args.settings)
    settings = root.get("main", root)
    quotas = {}
    for kind in ("movie", "tv"):
        q = settings["defaultQuotas"][kind]
        quotas[kind] = {"quotaLimit": number(q["quotaLimit"], 2**32 - 1),
                        "quotaDays": number(q["quotaDays"], 65535)}
    users = []
    seen = set()
    accounts = set()
    for row in read_members(args.users):
        uid = number(row["id"], minimum=1)
        account = row.get("plexId")
        if account is not None:
            number(account, minimum=1)
            if account in accounts:
                raise ValueError("Duplicate Plex account")
            accounts.add(account)
        if uid in seen:
            raise ValueError("Duplicate user")
        seen.add(uid)
        prefs = row.get("settings") or {}
        if not isinstance(prefs, dict):
            raise ValueError("Invalid preferences")
        user = {"id": uid, "plexId": account, "permissions": number(row["permissions"], 2**32 - 1),
                "blocked": uid in args.blocked_user or bool(row.get("blocked")),
                "notifications": bool(prefs.get("notificationAgents") or prefs.get("notificationTypes")),
                "watchlist": bool(prefs.get("watchlistSyncMovies") or prefs.get("watchlistSyncTv"))}
        for kind in ("movie", "tv"):
            for suffix, high in (("QuotaLimit", 2**32 - 1), ("QuotaDays", 65535)):
                key = kind + suffix
                if row.get(key) is not None:
                    user[key] = number(row[key], high)
        users.append(user)
    for ids, allowed in ((args.blocked_user, seen), (args.exempt_user, seen), (args.replace_account, accounts)):
        if len(set(ids)) != len(ids) or not set(ids).issubset(allowed):
            raise ValueError("Invalid exception")
    export = {"version": 1, "defaultPermissions": number(settings["defaultPermissions"], 2**32 - 1),
              "defaultQuotas": quotas, "users": users, "useDefaults": args.use_defaults,
              "replace": args.replace_account}
    if args.bridge_limit is not None:
        export["bridge"] = {"seasonsPerShow": number(args.bridge_limit, 100, 1),
                            "exemptUsers": args.exempt_user, "approvePending": args.approve_pending}
    elif args.exempt_user or args.approve_pending:
        raise ValueError("Specify the legacy limit first")
    samples = []
    for user in users:
        if user["plexId"] is None or user["blocked"] or user["permissions"] & 2:
            continue
        sample = {"plexAccountId": str(user["plexId"]), "admission": "individual",
                  "at": datetime.datetime.now(datetime.timezone.utc).isoformat()}
        for quality in ("hd", "4k"):
            samples.append(dict(sample, media="movie", quality=quality))
            samples.append(dict(sample, media="seasons", seasons=[1, 2, 3], quality=quality))
        samples.append(dict(sample, media="episode", seasons=[1], episodeNumber=1, quality="hd"))
        break
    return {"export": export, "enable": args.enable, "samples": samples}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--settings", type=Path, required=True, help="Local settings.json or saved main settings")
    parser.add_argument("--users", type=Path, nargs="+", required=True, help="All saved user pages or one JSON array")
    parser.add_argument("--output", type=Path, required=True, help="New file in a private directory")
    parser.add_argument("--blocked-user", type=int, action="append", default=[], help="Deny requests for this Seerr ID")
    parser.add_argument("--bridge-limit", type=int, help="Number of seasons per show")
    parser.add_argument("--exempt-user", type=int, action="append", default=[], help="Exempt this Seerr ID from that limit")
    parser.add_argument("--approve-pending", action="store_true", help="Automatically approve eligible HD season requests within that limit")
    parser.add_argument("--replace-account", type=int, action="append", default=[], help="Replace personal settings for this Plex account")
    parser.add_argument("--use-defaults", action="store_true", help="Propose defaults for the whole household")
    parser.add_argument("--enable", action="store_true", help="Propose activating policy enforcement at apply")
    args = parser.parse_args(argv)
    try:
        prepared = prepare(args)
        fd = os.open(args.output, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            json.dump(prepared, stream, indent=2)
            stream.write("\n")
    except (ValueError, KeyError, AttributeError, TypeError, OSError, RecursionError):
        parser.error("Check settings, complete user pages, unique numeric IDs, exceptions and unused output path.")
    print("Created a private preview input. No settings have changed.")


if __name__ == "__main__":
    main()
