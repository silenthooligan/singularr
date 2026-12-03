"""Bounded, read-only provider search adapters. Each route has one operator-selected origin."""
import json
import re
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from typing import NamedTuple
from urllib.parse import quote, urlencode

from bs4 import BeautifulSoup


@dataclass(frozen=True)
class Page:
    path: str
    rows: str
    title: str
    size: str = ""
    title_attr: str = ""
    empty: str = ""


PAGES = {
    "1337x": Page("search/{q}/1/", 'tr:has(a[href^="/torrent/"])', 'a[href^="/torrent/"]', 'td[class^="coll-4"]', empty="no results"),
    "bitsearch": Page("search?q={q}&page=1", "div.space-y-4 > div.bg-white > div.items-start", "h3 a", "div.space-y-2 > span:nth-child(2), span.space-x-1:nth-child(2)", empty="no results"),
    "glodls": Page("search_results.php?search={q}&cat=0&incldead=1&inclexternal=0&lang=0", "table.ttable_headinner tr.t-row", "td:nth-child(2) a[title]", "td:nth-child(5)", "title", "no torrents"),
    "magnetcat": Page("search-{q}-0-0-1.html", "article.zsky-result-row", 'a[href^="/hash/"]', "div.zsky-result-meta span:nth-child(2)", empty="没有找到"),
    "torrentcore": Page("search?s={q}", "div.content font:has(> a)", "a", empty="no results"),
    "torrentbyte": Page("?q={q}", "table tr:has(td[title])", "td:nth-child(1)", "td:nth-child(3)", "title", "no matching torrent records"),
    "torrentdownload": Page("search?q={q}", "table.table2 tr:has(span.smallish)", 'div.tt-name a[href^="/"]', "td:nth-child(3)", empty="no results"),
    "torrenting": Page("t?q={q}&qf=ti", 'table.t1 tr:has(a[href^="/t/"])', 'a[href^="/t/"]', "td:nth-last-child(3)", empty="no torrents"),
    "torrentqq": Page("search?q={q}", 'ul#searchresult li:has(a[href$=".html"][title])', 'a[href$=".html"][title]', "div.wr-size", "title", "검색된"),
    "uindex": Page("search.php?search={q}&c=0", 'table.sr-table tr:has(a[href^="/details.php?id="])', 'a[href^="/details.php?id="]', "td.sr-col-size", empty="no results"),
}
# These endpoints return an actual newest-first snapshot in one upstream request.
RECENT = {
    "nyaasi": "?page=rss",
    "knaben": "v1",
    "yts": "api/v2/list_movies.json?sort_by=date_added&order_by=desc&limit=25",
}
ADAPTERS = set(PAGES) | {"knaben", "thepiratebay", "nyaasi", "yts"}


class Candidate(NamedTuple):
    name: str
    size: int | None
    imdb: str | None = None
    provider_id: str | None = None


def search_path(adapter, query, limit):
    encoded = quote(query, safe="")
    if adapter in PAGES:
        return PAGES[adapter].path.format(q=encoded)
    if adapter == "knaben":
        return "v2/search?" + urlencode({"q": query, "s": limit, "o": "seeders"})
    if adapter == "thepiratebay":
        return "q.php?" + urlencode({"q": query})
    if adapter == "nyaasi":
        return "?" + urlencode({"page": "rss", "q": query})
    if adapter == "yts":
        return "api/v2/list_movies.json?" + urlencode({"query_term": query, "limit": min(limit, 50)})
    raise ValueError("Unknown adapter")


def byte_size(value):
    if value is None:
        return None
    text = str(value).strip().replace(",", "")
    if text.isascii() and text.isdigit():
        count = int(text)
        return count if count < 2**63 else None
    match = re.search(r"(?i)(\d+(?:\.\d+)?)\s*([KMGT])(i?B)\b", text)
    if match:
        count = float(match[1]) * 1024 ** ("KMGT".index(match[2].upper()) + 1)
        return int(count) if count < 2**63 else None
    return None


def html_rows(adapter, data):
    spec = PAGES[adapter]
    soup = BeautifulSoup(data, "html.parser")
    items = []
    for row in soup.select(spec.rows, limit=200):
        title = row.select_one(spec.title)
        if title is None:
            continue
        name = title.get(spec.title_attr, "") if spec.title_attr else title.get_text(" ", strip=True)
        if adapter == "magnetcat":
            for badge in title.select("span"):
                badge.decompose()
            name = title.get_text(" ", strip=True)
        size = row.select_one(spec.size) if spec.size else None
        if name:
            link = title if title.has_attr("href") else title.select_one("a[href]")
            items.append(Candidate(name, byte_size(size.get_text(" ", strip=True)) if size else None,
                                   provider_id=link.get("href") if link else None))
    if items:
        return items
    words = soup.get_text(" ", strip=True).casefold()
    if spec.empty and spec.empty in words:
        return []
    raise ValueError("Unrecognized results page")


def parse(adapter, data):
    if adapter in PAGES:
        return html_rows(adapter, data)
    if adapter == "nyaasi":
        feed = ET.fromstring(data)
        if feed.tag != "rss" or feed.find("channel") is None:
            raise ValueError("Unrecognized RSS")
        return [Candidate(r.findtext("title"), byte_size(r.findtext("{*}size")),
                          provider_id=r.findtext("guid") or r.findtext("link")) for r in feed.findall("./channel/item")]
    doc = json.loads(data)
    if adapter == "knaben":
        hits = doc["hits"] if isinstance(doc, dict) else doc
        if not isinstance(hits, list):
            raise ValueError("Unrecognized hits")
        return [Candidate(r["title"], byte_size(r.get("bytes")), provider_id=r.get("id") or r.get("hash")) for r in hits]
    if adapter == "thepiratebay":
        if not isinstance(doc, list):
            raise ValueError("Unrecognized results")
        return [Candidate(r["name"], byte_size(r.get("size")), r.get("imdb"), str(r["id"])) for r in doc if str(r["id"]) != "0"]
    if doc.get("status") != "ok":
        raise ValueError("Movie provider unavailable")
    data = doc["data"]
    movies = data.get("movies", []) if data["movie_count"] == 0 else data["movies"]
    items = []
    for movie in movies:
        for release in movie.get("torrents", []):
            parts = [movie.get("title_long") or movie["title"], release.get("quality"), release.get("type"), release.get("video_codec"), release.get("edition"), "YTS"]
            items.append(Candidate(" ".join(str(p) for p in parts if p), byte_size(release.get("size_bytes")),
                                   movie.get("imdb_code"), release.get("hash")))
    return items
