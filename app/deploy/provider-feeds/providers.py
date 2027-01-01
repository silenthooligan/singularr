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
    seeders: int | None = None
    # The torrent's info hash, or the magnet link the provider gives. None: the release can be seen, not downloaded.
    torrent: str | None = None


def menu(key, label, pairs):
    return {"key": key, "label": label, "choices": [{"value": k, "label": v} for k, v in pairs]}


ORDER = menu("order", "Sort direction", [("desc", "Descending"), ("asc", "Ascending")])
def sorting(created, extra=()):
    return menu("sort", "Provider sort", [(created, "Date added"), ("seeders", "Seeders"), ("size", "Size"), *extra])


UPLOADER = {"key": "uploader", "label": "Uploader name", "choices": []}
SEARCH_FIELDS = {
    "1337x": [sorting("time"), ORDER, UPLOADER],
    "bitsearch": [sorting("created"), ORDER],
    "glodls": [sorting("id", [("name", "Title")]), ORDER],
    "magnetcat": [menu("sort","Provider sort",[("0","Relevance"),("1","Size"),("2","Date added")]),
                  menu("category","Provider category",[("0","All"),("1","Movies and TV"),("2","Music"),("3","Images"),("4","Documents"),("5","Archives"),("6","Apps"),("7","Other")])],
    "nyaasi": [sorting("id"), ORDER, menu("filter","Release filter",[("0","All releases"),("1","Exclude remakes"),("2","Trusted uploads")]),
               menu("category","Provider category",[("0_0","All"),("1_0","Anime"),("1_1","Anime music videos"),("1_2","English-translated anime"),("1_3","Other translated anime"),("1_4","Raw anime"),("2_0","Audio"),("3_0","Literature"),("4_0","Live action"),("4_1","English-translated live action"),("4_2","Live-action idol videos"),("4_3","Other translated live action"),("4_4","Raw live action"),("5_0","Pictures"),("6_0","Software")])],
    "torrentdownload": [menu("sort","Provider sort",[("d","Date added"),("_","Seeders")])],
    "thepiratebay": [UPLOADER],
    "yts": [menu("sort","Provider sort",[("date_added","Date added"),("year","Release year"),("rating","Rating"),("seeds","Seeders"),("title","Title")]), ORDER,
            menu("quality","Release quality",[("720p","720p"),("1080p","1080p"),("2160p","2160p"),("3D","3D")])],
}


def search_options(adapter, raw):
    allowed = {f["key"]: f for f in SEARCH_FIELDS.get(adapter, [])}
    options = {}
    for part in raw.split("|") if raw else ():
        key, sep, value = part.partition("=")
        field = allowed.get(key)
        if not field or not sep or key in options:
            raise ValueError("Unknown or duplicate search option")
        if field["choices"]:
            if value not in {c["value"] for c in field["choices"]}:
                raise ValueError("Unknown search choice")
        elif not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9 ._~-]{0,79}", value):
            raise ValueError("Invalid uploader name")
        options[key] = value
    return options


def search_path(adapter, query, limit, options=None):
    options = options or {}
    encoded = quote(query, safe="")
    if adapter == "1337x" and ("sort" in options or "order" in options):
        return f"sort-search/{encoded}/{options.get('sort','time')}/{options.get('order','desc')}/1/"
    if adapter == "magnetcat" and options:
        return f"search-{encoded}-{options.get('category','0')}-{options.get('sort','0')}-1.html"
    if adapter == "torrentdownload" and options.get("sort")=="d":
        return "searchd?q="+encoded
    if adapter in PAGES:
        path = PAGES[adapter].path.format(q=encoded)
        if adapter in ("bitsearch","glodls") and options:
            params={("sortBy" if adapter=="bitsearch" else "sort"):options.get("sort","created" if adapter=="bitsearch" else "id"),
                    "order":options.get("order","desc")}
            path+="&"+urlencode(params)
        return path
    if adapter == "knaben":
        return "v2/search?" + urlencode({"q": query, "s": limit, "o": "seeders"})
    if adapter == "thepiratebay":
        return "q.php?" + urlencode({"q": query})
    if adapter == "nyaasi":
        params = {"page": "rss", "q": query}
        params.update({wire:options[key] for key,wire in (("filter","f"),("category","c"),("sort","s"),("order","o")) if key in options})
        return "?" + urlencode(params)
    if adapter == "yts":
        params = {"query_term": query, "limit": min(limit, 50)}
        params.update({wire:options[key] for key,wire in (("sort","sort_by"),("order","order_by"),("quality","quality")) if key in options})
        return "api/v2/list_movies.json?" + urlencode(params)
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


def html_rows(adapter, data, uploader=None):
    spec = PAGES[adapter]
    soup = BeautifulSoup(data, "html.parser")
    items = []
    rows=soup.select(spec.rows, limit=200)
    for row in rows:
        if uploader:
            author=row.select_one('td[class^="coll-5"] a')
            if not author or author.get_text(strip=True).casefold()!=uploader.casefold():continue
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
            href = link.get("href") if link else None
            magnet = row.select_one('a[href^="magnet:?"]')
            hashed = re.search(r"/([0-9A-Fa-f]{40})(?![0-9A-Fa-f])", href or "")
            items.append(Candidate(name, byte_size(size.get_text(" ", strip=True)) if size else None, provider_id=href,
                                   torrent=magnet["href"] if magnet else hashed[1] if hashed else None))
    if items or (rows and uploader):
        return items
    words = soup.get_text(" ", strip=True).casefold()
    if spec.empty and spec.empty in words:
        return []
    raise ValueError("Unrecognized results page")


def parse(adapter, data, options=None):
    options = options or {}
    if adapter in PAGES:
        return html_rows(adapter, data, options.get("uploader"))
    if adapter == "nyaasi":
        feed = ET.fromstring(data)
        if feed.tag != "rss" or feed.find("channel") is None:
            raise ValueError("Unrecognized RSS")
        return [Candidate(r.findtext("title"), byte_size(r.findtext("{*}size")),
                          provider_id=r.findtext("guid") or r.findtext("link"), seeders=r.findtext("{*}seeders"),
                          torrent=r.findtext("{*}infoHash")) for r in feed.findall("./channel/item")]
    doc = json.loads(data)
    if adapter == "knaben":
        hits = doc["hits"] if isinstance(doc, dict) else doc
        if not isinstance(hits, list):
            raise ValueError("Unrecognized hits")
        return [Candidate(r["title"], byte_size(r.get("bytes")), provider_id=r.get("id") or r.get("hash"),seeders=r.get("seeders"),
                          torrent=r.get("magnetUrl") or r.get("hash")) for r in hits]
    if adapter == "thepiratebay":
        if not isinstance(doc, list):
            raise ValueError("Unrecognized results")
        return [Candidate(r["name"], byte_size(r.get("size")), r.get("imdb"), str(r["id"]),r.get("seeders"),r.get("info_hash")) for r in doc if str(r["id"]) != "0" and (not options.get("uploader") or str(r.get("username","")).casefold()==options["uploader"].casefold())]
    if doc.get("status") != "ok":
        raise ValueError("Movie provider unavailable")
    data = doc["data"]
    movies = data.get("movies", []) if data["movie_count"] == 0 else data["movies"]
    items = []
    for movie in movies:
        for release in movie.get("torrents", []):
            parts = [movie.get("title_long") or movie["title"], release.get("quality"), release.get("type"), release.get("video_codec"), release.get("edition"), "YTS"]
            items.append(Candidate(" ".join(str(p) for p in parts if p), byte_size(release.get("size_bytes")),
                                   movie.get("imdb_code"), release.get("hash"),release.get("seeds"),release.get("hash")))
    return items
