"""An isolated protocol fixture. It serves only capabilities and typed movie/episode searches."""
import json
import os
import time
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlencode, urlsplit
from xml.sax.saxutils import escape


class DirectFeed(BaseHTTPRequestHandler):
    def do_GET(self):
        address = urlsplit(self.path)
        params = parse_qs(address.query)
        query = params.get("t", [""])[0]
        if address.path not in ("/usenet/api", "/torrent/api", "/public/api"):
            self.send_error(404)
            return
        if address.path != "/public/api" and params.get("apikey") != [os.environ["FIXTURE_LIMITED"]]:
            body = '<error code="100" description="Incorrect credentials"/>'
        elif query == "caps":
            body = ('<caps><limits max="25"/><searching><movie-search available="yes" supportedParams="tmdbid"/>'
                    '<tv-search available="yes" supportedParams="tmdbid,q,season,ep"/></searching></caps>')
        elif query == "search" and "offset" in params:
            # A newest-only endpoint with one corrected release and an out-of-order arrival.
            phase = Path("/tmp/singularr-feed-next").exists()
            entries = [(1, "Revised" if phase else "Original"), (4, "Late"), (2, "Older")] if phase else [(1, "Original"), (2, "Older")]
            items = "".join(f"<item><guid>private-fixture-{key}</guid><title>Inbox.{name}.2020.1080p.WEB-DL</title></item>" for key, name in entries)
            body = f'<rss><channel><response offset="0" total="{len(entries)}"/>{items}</channel></rss>'
        elif address.path == "/torrent/api" and query == "tvsearch" and params.get("tmdbid"):
            # This source advertises TV identifiers but has only title-indexed episode releases.
            body = "<rss><channel/></rss>"
        elif query in ("movie", "tvsearch") and (params.get("tmdbid") or
                (query=="tvsearch" and params.get("q")==["Northern Road"])):

            movie = query == "movie"
            id_value = params.get("tmdbid",["65002"])[0]
            if not id_value.isdigit() or (not movie and (not params.get("season") or not params.get("ep"))):
                self.send_error(400)
                return
            name = "North.Road.2020" if movie else "Northern.Road.S%02dE%02d" % (int(params["season"][0]), int(params["ep"][0]))
            if address.path=="/torrent/api":
                required = "2040,2050" if movie else "5040"
                if params.get("cat") != [required]:
                    self.send_error(400)
                    return
            ns = "torznab" if address.path.startswith("/torrent") else "newznab"
            item = (f'<item><title>{escape(name)}.1080p.WEB-DL</title><guid>fixture-private-guid-{name}</guid>'
                    f'<{ns}:attr name="seeders" value="3"/><{ns}:attr name="tmdbid" value="{id_value}"/><enclosure url="https://example.org/private-download" length="4194304"/></item>')
            body = f'<rss xmlns:{ns}="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel>{item}{item}</channel></rss>'
        else:
            self.send_error(400)
            return
        data = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/xml")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


def exercise(api):
    base = "http://plex-fixture:9777"
    template = {"name":"Direct Usenet","protocol":"newznab","endpoint":base+"/usenet/api","enabled":True}
    key = os.environ["FIXTURE_LIMITED"]
    assert not any(i["type"]=="prowlarr" and i.get("configured") for i in api("/integrations")[1]["integrations"])
    code, usenet = api("/indexers","POST",{**template,"apiKey":key})
    assert code==201 and usenet["keySet"], (code,usenet)
    code, torrent = api("/indexers","POST",{**template,"protocol":"torznab","name":"Torrents","endpoint":base+"/torrent/api","apiKey":key})
    assert code==201 and torrent["keySet"], (code,torrent)
    code, public = api("/indexers","POST",{**template,"name":"Public feed","endpoint":base+"/public/api","enabled":False})
    assert code==201 and not public["keySet"], (code,public)
    tpath="/indexers/"+torrent["id"]
    tconfig={**template,"name":"Torrents","protocol":"torznab","endpoint":base+"/torrent/api","enabled":True}
    tprefs={**torrent["preferences"],"priority":2,"tags":["archive"],"movieCategories":[2050,2040],"episodeCategories":[5040],"minimumSeeders":2}
    assert api(tpath,"PUT",{**tconfig,"revision":1,"preferences":{**tprefs,"priority":51}})[0]==400
    assert api(tpath,"PUT",{**tconfig,"revision":1,"preferences":{**tprefs,"providerOptions":{"sort":"seeders"}}})[0]==400
    code,torrent=api(tpath,"PUT",{**tconfig,"revision":1,"preferences":tprefs})
    assert code==200 and torrent["preferences"]["movieCategories"]==[2040,2050]
    route="/indexers/"+usenet["id"]
    for feed in (usenet,torrent,public):
        code,caps=api("/indexers/"+feed["id"]+"/capabilities")
        assert code==200 and caps["indexers"][0]["episodes"] and caps["indexers"][0]["movies"],(code,caps)
    assert api("/indexers","POST",template)[0]==409
    assert api(route,"PUT",{**template,"revision":1,"endpoint":base+"/new/api"})[0]==400
    code,current=api(route,"PUT",{**template,"name":"Renamed source","revision":1})
    assert code==200 and current["keySet"] and current["revision"]==2
    assert api(route,"PUT",{**template,"revision":1})[0]==409
    assert api(route+"/test","POST",{**template,"revision":1})[0]==409
    assert api(route+"/test","POST",{**template,"revision":2,"apiKey":"incorrect"})[0]==502
    assert api(route+"/test","POST",{**template,"revision":2})[0]==200
    assert next(x for x in api("/indexers")[1] if x["id"]==usenet["id"])["revision"]==2
    options=api("/libraries/options")[1]
    for kind,tmdb in (("movie",65001),("show",65002)):
        body={"kind":kind,"choices":{"displayName":"Direct search "+kind,"mode":"native","manager":None,
              "profile":options[kind]["nativeProfiles"][0],"visible":False},"destinations":[]}
        code,library=api("/libraries","POST",body,"direct-fixture-"+kind)
        assert code==201,(code,library)
        params={"library":library["id"],"revision":library["revision"]}
        if kind=="show": params.update(season=1,episode=2)
        url=f"/titles/{kind}-{tmdb}/native-releases?"+urlencode(params)
        code,result=api(url+"&source=direct")
        assert code==200,(code,result)
        assert "private-guid" not in json.dumps(result) and "private-download" not in json.dumps(result)
        sources,offers=result["results"]["sources"],result["results"]["offers"]
        assert {s["name"] for s in sources if s["status"]=="Answered"}=={"Renamed source","Torrents"},sources
        assert len(offers)==2 and all(o["score"] is not None for o in offers), offers
        assert api(url+"&source=prowlarr")[1]["results"]["sources"]==[]
        code,replay=api(url)
        assert code==200 and len(replay["results"]["offers"])==len(offers)
        assert sorted(o["score"] for o in replay["results"]["offers"])==sorted(o["score"] for o in offers)
        code,change_feed=api("/release-inbox/changes?after=0")
        assert code==200 and change_feed["next"]>0
        assert "private-guid" not in json.dumps(change_feed) and "private-download" not in json.dumps(change_feed)
        assert api("/release-inbox/changes?after="+str(change_feed["next"]))[1]["changes"]==[]
        if kind=="movie":
            assert offers[0]["source"]=="Torrents" and offers[0]["priority"]==2
            code,torrent=api(tpath,"PUT",{**tconfig,"revision":torrent["revision"],"preferences":{**tprefs,"interactive":False,"minimumSeeders":4}})
            assert code==200
            replay=api(url)[1]["results"]["offers"]
            assert any(o["source"]=="Torrents" and not o["accepted"] and any(r["label"]=="Below minimum seeders" for r in o["reasons"]) for o in replay)
            assert any(s["name"]=="Torrents" and s["status"]=="Live search disabled" for s in api(url+"&source=direct")[1]["results"]["sources"])
            code,torrent=api(tpath,"PUT",{**tconfig,"revision":torrent["revision"],"preferences":tprefs})
            assert code==200
        if kind=="show":
            assert api(route,"PUT",{**template,"revision":2,"apiKey":"refused"})[0]==200
            sources=api(url+"&source=direct")[1]["results"]["sources"]
            assert sorted(s["status"] for s in sources)==["Access refused","Answered"],sources
            # The failed key invalidates the previously cached capabilities.
            code,restored=api(route,"PUT",{**template,"revision":3,"apiKey":key,"enabled":False})
            assert code==200 and restored["keySet"] and key not in json.dumps(restored)
            assert [s["name"] for s in api(url+"&source=direct")[1]["results"]["sources"]]==["Torrents"]
            code,restored=api(route,"PUT",{**template,"revision":4})
            assert code==200 and restored["revision"]==5 and restored["keySet"]
            code,caps=api(route+"/capabilities")
            assert code==200 and caps["indexers"][0]["episodes"] and key not in json.dumps(caps)
            code,result=api(url+"&source=direct")
            assert code==200 and key not in json.dumps(result)
            assert sorted(s["status"] for s in result["results"]["sources"])==["Answered","Answered"]
        assert api("/libraries/"+library["id"]+"?revision=1","DELETE")[0] in (200,204)
    # A connection test or credential preview can spend a single remaining query.
    for source in (usenet, public):
        settings = {"mode":"off","revision":0,"account":"","dailyLimit":10,
                    "hourlyLimit":1,"manualReserve":0,"intervalMinutes":30}
        assert api("/release-inbox/sources/"+source["id"],"PUT",settings)[0]==204
    assert api(route+"/test","POST",{**template,"revision":5,"apiKey":key})[0]==200
    assert api("/indexers/"+public["id"]+"/capabilities")[0]==200
    blocked,detail=api(route+"/capabilities")
    assert blocked==502 and "allowance" in detail["detail"],(blocked,detail)
    verify_collection(api, torrent["id"])
    assert api(route+"?revision=1","DELETE")[0]==409
    for feed,rev in ((usenet,5),(torrent,torrent["revision"]),(public,1)):
        assert api("/indexers/"+feed["id"]+"?revision="+str(rev),"DELETE")[0]==204
    assert api("/indexers")== (200,[])


def verify_collection(api, source):
    settings = "/release-inbox/sources"
    cursor = api("/release-inbox/changes?after=0")[1]["next"]
    body = {"mode": "recent", "account": "fixture-budget", "dailyLimit": 60,
            "manualReserve": 12, "intervalMinutes": 30}
    flag = Path("/tmp/singularr-feed-next")
    flag.unlink(missing_ok=True)
    try:
        for step, expected in enumerate(("Initial snapshot", "Overlap observed")):
            if step:
                flag.touch()
            assert api(settings+"/"+source, "PUT", {**body, "revision": step})[0] == 204
            deadline = time.monotonic()+150
            while True:
                state = next(s for s in api(settings)[1] if s["id"] == source)
                if state["coverage"] == expected:
                    break
                if time.monotonic() > deadline:
                    raise AssertionError((expected, state["coverage"], state["used"]))
                time.sleep(1)
            replay = api("/release-inbox/changes?after="+str(cursor))[1]
            names = [event["release"]["name"] for event in replay["changes"] if event["source"] == source]
            expected_names = ["Revised","Late"] if step else ["Original","Older"]
            assert names == [f"Inbox.{name}.2020.1080p.WEB-DL" for name in expected_names], names
            assert api("/release-inbox/changes?after="+str(cursor))[1] == replay
            assert state["used"] == step+1, state
            assert state["liveRemaining"] == 60-state["used"]
            assert state["collectionRemaining"] == 48-state["used"]
            assert any("Inbox." in r["name"] for r in api("/release-inbox?q=Inbox")[1]["releases"])
            cursor = replay["next"]
    finally:
        flag.unlink(missing_ok=True)


if __name__=="__main__":
    ThreadingHTTPServer(("0.0.0.0",9777),DirectFeed).serve_forever()
