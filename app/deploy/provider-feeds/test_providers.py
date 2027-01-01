import gzip
import io
import json
import tempfile
import threading
import unittest
import xml.etree.ElementTree as ET
from http.client import HTTPConnection
from pathlib import Path
from unittest.mock import patch
from urllib.error import HTTPError

import providers
import server


class ProviderTests(unittest.TestCase):
    def test_duplicate_titles_have_stable_source_scoped_ids(self):
        rows = [providers.Candidate("Example", 42, provider_id="private-link-1"),
                providers.Candidate("Example", 42, provider_id="private-link-2"),
                providers.Candidate("Another", None)]
        def ids(source):
            return [g.text for g in server.feed(source, rows, 15).findall("./channel/item/guid")]
        self.assertEqual(ids("first"), ids("first"))
        self.assertEqual(len(set(ids("first") + ids("second"))), 6)
        self.assertNotIn(b"private-link", ET.tostring(server.feed("first", rows, 15)))

    def test_compressed_page_and_expansion_limit(self):
        page = b"<html>Example</html>"
        response = io.BytesIO(gzip.compress(page))
        response.headers = {"Content-Encoding": "gzip"}
        self.assertEqual(server.read_body(response), page)
        response = io.BytesIO(gzip.compress(b"x" * 1000))
        response.headers = {"Content-Encoding": "gzip"}
        with patch("server.MAX_BODY", 100), self.assertRaises(ValueError):
            server.read_body(response)

    def test_operator_search_options_reach_each_provider(self):
        cases = {
            "nyaasi": ("filter=2|category=1_2|sort=seeders|order=desc", "f=2&c=1_2&s=seeders&o=desc"),
            "1337x": ("sort=size|order=asc", "sort-search/Example/size/asc/1/"),
            "torrentdownload": ("sort=d", "searchd?q=Example"),
            "bitsearch": ("sort=created|order=asc", "sortBy=created&order=asc"),
            "glodls": ("sort=name|order=desc", "sort=name&order=desc"),
            "magnetcat": ("sort=1|category=1", "search-Example-1-1-1.html"),
            "yts": ("quality=2160p", "quality=2160p"),
        }
        for adapter,(encoded,fragment) in cases.items():
            with self.subTest(adapter=adapter):
                options=providers.search_options(adapter,encoded)
                self.assertIn(fragment,providers.search_path(adapter,"Example",15,options))
        for adapter,encoded in [("nyaasi","origin=https://other.test"),("nyaasi","filter=2|filter=0"),("yts","quality=invalid")]:
            with self.assertRaises(ValueError):providers.search_options(adapter,encoded)
        rows=b'[{"id":"2","size":"20","name":"kept","username":"Author","seeders":"5"},{"id":"3","name":"other"}]'
        found=providers.parse("thepiratebay",rows,{"uploader":"author"})
        self.assertEqual([c.name for c in found],["kept"])
        self.assertEqual(server.feed("fixture",found,5).find(".//{*}attr[@name='seeders']").get("value"),"5")

    def test_a_release_carries_the_magnet_its_provider_gives_or_one_of_its_hash(self):
        digits = "0123456789abcdef0123456789abcdef01234567"
        own = f"magnet:?xt=urn:btih:{digits}&dn=Example&tr=udp%3A%2F%2Ftracker.example%3A80"
        cases = {
            "knaben": json.dumps({"hits": [{"title": "Example", "magnetUrl": own, "hash": "f" * 40}]}).encode(),
            "thepiratebay": json.dumps([{"id": "2", "name": "Example", "info_hash": digits.upper()}]).encode(),
            "nyaasi": f'<rss xmlns:nyaa="https://nyaa.example/xmlns"><channel><item><title>Example</title><nyaa:infoHash>{digits}</nyaa:infoHash></item></channel></rss>'.encode(),
            "yts": json.dumps({"status": "ok", "data": {"movie_count": 1, "movies": [{"title": "Example", "torrents": [{"hash": digits}]}]}}).encode(),
            "magnetcat": f'<article class="zsky-result-row"><a href="/hash/{digits}.html">Example</a></article>'.encode(),
            "uindex": f'<table class="sr-table"><tr><td><a href="{own}">M</a><a href="/details.php?id=1">Example</a></td></tr></table>'.encode(),
        }
        for adapter, page in cases.items():
            with self.subTest(adapter=adapter):
                item = server.feed(adapter, providers.parse(adapter, page), 5).find("./channel/item")
                attrs = {a.get("name"): a.get("value") for a in item.findall("{*}attr")}
                self.assertEqual(attrs["infohash"].lower(), digits)
                self.assertIn(digits, attrs["magneturl"].lower())
                self.assertNotIn(" ", attrs["magneturl"])
        self.assertEqual(server.magnet("Example", own), (own, digits))
        made, _ = server.magnet("A & B", own.replace("Example", "A B"))
        self.assertIn("&dn=A%20%26%20B&tr=udp%3A%2F%2F", made)

    def test_what_names_no_torrent_gives_no_link(self):
        for torrent in (None, "", "1", "0" * 40, "g" * 40, "https://feed.example/1.torrent", "magnet:?dn=Example", "magnet:?xt=urn:btmh:1220"):
            with self.subTest(torrent=torrent):
                item = server.feed("one", [providers.Candidate("Example", 4, torrent=torrent)], 5).find("./channel/item")
                self.assertEqual(item.findall("{*}attr"), [])

    def test_document_formats(self):
        self.assertEqual(providers.parse("knaben", b'{"hits":[{"id":"item-1","title":"Example","bytes":45}]}'), [("Example", 45, None, "item-1", None, None)])
        self.assertEqual(providers.parse("thepiratebay", b'[{"id":"0","name":"No results"}]'), [])
        self.assertEqual(providers.parse("nyaasi", b'<rss><channel><item><guid>entry-2</guid><title>Example</title><size>1.5 GiB</size></item></channel></rss>'), [("Example", 1610612736, None, "entry-2", None, None)])
        self.assertEqual(providers.parse("yts", b'{"status":"ok","data":{"movie_count":0}}'), [])
        movie = {"title_long": "Example (2020)", "imdb_code": "tt1234567", "torrents": [{"quality": "1080p", "size_bytes": 42}]}
        found = providers.parse("yts", json.dumps({"status": "ok", "data": {"movie_count": 1, "movies": [movie]}}))
        self.assertEqual(found, [("Example (2020) 1080p YTS", 42, "tt1234567", None, None, None)])
        with self.assertRaises(ValueError):
            providers.parse("torrentbyte", b"<html>Sign in</html>")

    def test_html_sources(self):
        cases = {
            "1337x": '<table><tr><td><a href="/torrent/1">Example</a></td></tr></table>',
            "bitsearch": '<div class="space-y-4"><div class="bg-white"><div class="items-start"><h3><a>Example</a></h3></div></div></div>',
            "glodls": '<table class="ttable_headinner"><tr class="t-row"><td></td><td><a title="Example">Open</a></td></tr></table>',
            "magnetcat": '<article class="zsky-result-row"><a href="/hash/x">Example<span>QA</span></a></article>',
            "torrentcore": '<div class="content"><font><a href="/1">Example</a></font></div>',
            "torrentbyte": '<table><tr><td title="Example">Open</td></tr></table>',
            "torrentdownload": '<table class="table2"><tr><td><div class="tt-name"><span class="smallish"></span><a href="/1">Example</a></div></td></tr></table>',
            "torrenting": '<table class="t1"><tr><td><a href="/t/1">Example</a></td></tr></table>',
            "torrentqq": '<ul id="searchresult"><li><a href="1.html" title="Example">Open</a></li></ul>',
            "uindex": '<table class="sr-table"><tr><td><a href="/details.php?id=1">Example</a></td></tr></table>',
        }
        self.assertEqual(set(cases), set(providers.PAGES))
        for adapter, page in cases.items():
            with self.subTest(adapter=adapter):
                result = providers.parse(adapter, page.encode())
                self.assertEqual([row.name for row in result], ["Example"])
                guid = server.feed(adapter, result, 15).find("./channel/item/guid")
                self.assertRegex(guid.text, r"^urn:singularr:[a-f0-9]{64}$")
                self.assertEqual(guid.get("isPermaLink"), "false")
                self.assertIn("A%2FB", providers.search_path(adapter, "A/B", 15))

    def test_origin_and_cookie_validation(self):
        with tempfile.TemporaryDirectory() as tmp:
            cfg = Path(tmp) / "providers.json"
            for route in ({"origin": "http://feed.example"}, {"origin": "https://feed.example", "cookieFile": "../other.cookie"}):
                cfg.write_text(json.dumps({"example": {"adapter": "knaben", **route}}))
                with self.assertRaises(ValueError):
                    server.load_routes(cfg)


class SearchTests(unittest.TestCase):
    def setUp(self):
        self.http = server.ThreadingHTTPServer(("127.0.0.1", 0), server.Handler)
        self.http.routes = {"sample": {"adapter": "knaben", "origin": "https://feed.example"}}
        threading.Thread(target=self.http.serve_forever, daemon=True).start()
        self.addCleanup(self.http.server_close)
        self.addCleanup(self.http.shutdown)

    def get(self, path):
        conn = HTTPConnection(*self.http.server_address, timeout=3)
        try:
            conn.request("GET", "/providers/sample?" + path)
            resp = conn.getresponse()
            return resp.status, resp.read()
        finally:
            conn.close()

    def test_scope_and_refusal(self):
        with patch("server.vpn_ready", return_value=True), patch("server.fetch", return_value=[providers.Candidate("Example", 42, "tt1234567", "upstream-id")]) as read:
            status, body = self.get("t=tvsearch&q=Example&season=1&ep=2&limit=15")
            self.assertEqual(status, 200)
            self.assertEqual(read.call_args.args[1:], ("Example S01E02", 15))
            self.assertEqual(ET.fromstring(body).findtext("./channel/item/title"), "Example")
            self.assertIsNotNone(ET.fromstring(body).findtext("./channel/item/guid"))
            read.side_effect = HTTPError("https://feed.example", 429, "limited", {}, None)
            self.assertEqual(self.get("t=movie&q=Example")[0], 429)
            self.assertEqual(self.get("t=tvsearch&q=Example&season=1")[0], 400)
            self.assertEqual(self.get("t=movie&q=Example&url=x")[0], 400)
        with patch("server.vpn_ready", return_value=False), patch("server.fetch") as read:
            self.assertEqual(self.get("t=movie&q=Example")[0], 503)
            read.assert_not_called()
