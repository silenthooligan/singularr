"""Nyaa release announcements received through the worker's acquisition VPN."""
import re
import secrets
import socket
import sqlite3
import ssl
import threading
import time
from contextlib import closing
from pathlib import Path

from providers import Candidate, byte_size

CHANNEL = "#nyaannounce"
# Format and announcer from autobrr's Nyaa definition. Match the publisher and item URL.
EVENT = re.compile(r"^\[[^\]]+\]\s*-\s*(.+?)\s*-\s*\(([.\d]+\s*[KMGT]?i?B)\)\s*-\s*\(?https?://nyaa\.si/view/(\d+)(?:/torrent)?\)?(?=\s|$)", re.I)
STYLE = re.compile(r"\x03(?:\d{1,2}(?:,\d{1,2})?)?|[\x02\x0f\x1d\x1f\x16]")


def release(line):
    line = re.sub(r"^@\S+ ", "", line)
    prefix, sep, text = line.partition(" :")
    words = prefix.split()
    if not sep or len(words) != 3 or not words[0].startswith(":") or words[0].split("!", 1)[0].lower() != ":nekoneko":
        return None
    if words[1] != "PRIVMSG" or words[2].lower() != CHANNEL:
        return None
    match = EVENT.search(STYLE.sub("", text))
    if not match or len(match[1]) > 700:
        return None
    return Candidate(match[1], byte_size(match[2]), provider_id="https://nyaa.si/view/" + match[3])


class Announcements:
    def __init__(self, folder, ready):
        self.db = Path(folder) / "nyaa-announces.sqlite"
        self.db.parent.mkdir(exist_ok=True, parents=True)
        with closing(sqlite3.connect(self.db)) as db:
            db.executescript("""
                CREATE TABLE IF NOT EXISTS metadata(epoch TEXT NOT NULL);
                CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY AUTOINCREMENT, item TEXT, name TEXT, size INTEGER, seen INTEGER NOT NULL);
                DROP INDEX IF EXISTS item_key;
                CREATE INDEX IF NOT EXISTS announce_item ON events(item);
                CREATE TABLE IF NOT EXISTS latest(item TEXT PRIMARY KEY, name TEXT NOT NULL, size INTEGER);
                INSERT OR IGNORE INTO latest SELECT item,name,size FROM events WHERE item IS NOT NULL ORDER BY seq DESC;
                CREATE TABLE IF NOT EXISTS subscription(id INTEGER PRIMARY KEY);
            """)
            if not db.execute("SELECT 1 FROM metadata").fetchone():
                db.execute("INSERT INTO metadata VALUES (?)", (secrets.token_hex(16),))
            db.commit()
        self.ready, self.lock, self.worker = ready, threading.Lock(), None
        self.last_read, self.state = 0, "Connecting"

    def page(self, after, limit, start=True):
        with self.lock:
            self.last_read = time.monotonic()
            if start and (self.worker is None or not self.worker.is_alive()):
                self.worker = threading.Thread(target=self.listen, daemon=True)
                self.worker.start()
            state = self.state
        with closing(sqlite3.connect(self.db)) as db:
            epoch = db.execute("SELECT epoch FROM metadata").fetchone()[0]
            floor = db.execute("SELECT min(seq) FROM events").fetchone()[0]
            rows = db.execute("SELECT seq,item,name,size FROM events WHERE seq>? ORDER BY seq LIMIT ?", (after, limit)).fetchall()
        gap = bool(after and floor and after < floor - 1) or any(row[1] is None for row in rows)
        return ([Candidate(name, size, provider_id=item) for _, item, name, size in rows if item],
                rows[-1][0] if rows else after, epoch, state, gap)

    def record(self, entry):
        with closing(sqlite3.connect(self.db)) as db:
            if entry:
                changed = db.execute("""INSERT INTO latest VALUES(?,?,?) ON CONFLICT(item) DO UPDATE SET name=excluded.name,size=excluded.size
                    WHERE latest.name IS NOT excluded.name OR latest.size IS NOT excluded.size""",
                    (entry.provider_id,entry.name,entry.size)).rowcount
                if not changed:
                    return
            db.execute("INSERT INTO events(item,name,size,seen) VALUES(?,?,?,unixepoch())",
                       (entry.provider_id, entry.name, entry.size) if entry else (None, None, None))
            if db.execute("DELETE FROM events WHERE seen<unixepoch()-2592000").rowcount:
                db.execute("DELETE FROM latest WHERE NOT EXISTS(SELECT 1 FROM events e WHERE e.item=latest.item)")
            db.commit()

    def listen(self):
        with closing(sqlite3.connect(self.db)) as db:
            first = db.execute("INSERT OR IGNORE INTO subscription VALUES(1)").rowcount
            db.commit()
        if not first:
            self.record(None)
        nick = "sg" + secrets.token_hex(5)
        delay = 4
        while time.monotonic() - self.last_read < 600:
            try:
                if not self.ready():
                    raise OSError("VPN unavailable")
                self.state = "Connecting"
                with socket.create_connection(("irc.rizon.net", 6697), timeout=25) as raw:
                    with ssl.create_default_context().wrap_socket(raw, server_hostname="irc.rizon.net") as irc:
                        irc.settimeout(200)
                        def send(command):
                            irc.sendall((command + "\r\n").encode("ascii"))
                        send("NICK " + nick)
                        send("USER " + nick + " 0 * :Singularr release subscriber")
                        with irc.makefile("rb") as stream:
                            while time.monotonic() - self.last_read < 600:
                                data = stream.readline(4097)
                                if not data or len(data) > 4096:
                                    raise OSError("IRC connection interrupted")
                                line = data.decode("utf-8", errors="replace").rstrip("\r\n")
                                words = line.split()
                                if line.startswith("PING "):
                                    irc.sendall(b"PONG " + data[5:])
                                elif len(words) >= 2 and words[1] == "001":
                                    send("JOIN " + CHANNEL)
                                elif len(words) >= 3 and words[1] == "366" and CHANNEL in words:
                                    self.state, delay = "Listening", 4
                                elif len(words) >= 2 and words[1] in ("433", "474", "475", "477", "KICK", "ERROR"):
                                    raise OSError("Channel unavailable")
                                elif item := release(line):
                                    self.record(item)
            except (OSError, sqlite3.Error):
                self.state = "Disconnected"
                self.record(None)
                time.sleep(delay + secrets.randbelow(4))
                delay = min(delay * 2, 180)
