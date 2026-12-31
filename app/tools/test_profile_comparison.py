"""Desktop quality profile comparisons with controllable, read-only preview responses."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles, QuietServer


def exercise(browser, base, width, imported):
    page = browser.new_page(viewport={"width": width, "height": 960}, reduced_motion="reduce")
    page.set_default_timeout(5000)
    page.emulate_media(color_scheme="dark" if imported else "light")
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))

    def local(route):
        url = urlsplit(route.request.url)
        if url.hostname != "127.0.0.1" or route.request.method != "GET":
            errors.append(route.request.url)
            return route.abort()
        if url.path == "/profile-test":
            return route.fulfill(content_type="text/html", body="""
              <meta charset="utf-8">
              <link rel="stylesheet" href="/css/singularr.css">
              <link rel="stylesheet" href="/css/pages/rules.css">
              <script defer src="/js/core.js"></script><script defer src="/js/profiles.js"></script>
              <main class="mq-page" style="margin-inline-start:220px"><div id="view"></div></main>""")
        route.continue_()

    page.route("**/*", local)
    page.goto(base + "/profile-test#profile=fixture")
    assert not errors, errors
    page.clock.install()
    page.clock.pause_at(page.evaluate("Date.now() + 1500"))
    page.evaluate("""async imported => {
        const ladder = [['Bluray-1080p'], ['WEBDL-1080p','WEBRip-1080p']];
        const profile = {
            id:'fixture',name:'Movie quality',compiled:{ladder,minScore:0,upgradeStep:25,cutoff:500},target:{kind:'movie',resolution:'1080p',
              sources:[['bluray'],['webdl']],acceptFrom:'webdl'},
            picture:{range:[],codec:[]}, sound:{formats:[],channels:[],languages:[]},
            more:{release:[],editions:[],rules:[{key:'fixture-rule',stance:'prefer',points:15}]},
            size:{},lists:{ranked:[]},scores:imported ? {ladder,cutoffQuality:'Bluray-1080p'} : {}
        };
        window.calls=[]; window.answers=[];
        profile.managerProfiles=['movies:HD','ultra:Prior name','old:Retired','bad:Unknown'];
        MQ.live=true;
        MQ.workspace={integrations:[{id:'movies',type:'radarr',name:'Movies'},
            {id:'ultra',type:'radarr',name:'Movies 4K'}, {id:'bad',type:'radarr',name:'Spare'}]};
        MQ.caller={kind:'owner'};
        MQ.fetchJson=async path=>{
            if(path!=='/setup/managers') throw Error(path);
            return ['movies','ultra','bad'].map(manager=>({kind:'movie',manager,ok:manager!=='bad',
                lastTitlesAt:'2026-12-03T14:45:00Z',profiles:['HD','UHD']}));
        };
        window.lookups=[];
        MQ.api=async path=>{
            if(path.startsWith('/profiles/')) return profile;
            lookups.push(path);
            return {items:[{id:12,title:'Signal',year:2025,kind:'movie'}]};
        };
        MQ.profiles.protectNavigation();
        MQ.send=(method,path,data)=>new Promise(resolve=>{
            calls.push({method,path,body:structuredClone(data)});
            answers.push(resolve);
        });
        window.reply=(index,mode)=>{
            const compiled={ladder,minScore:0,upgradeStep:50,cutoff:400,
                cutoffQuality:'Bluray-1080p',points:[{label:'Custom format',points:15}]};
            const given=calls[index].body.releases;
            if (mode==='missing' || mode==='error')
                return answers[index]({ok:false,status:mode==='missing'?404:503,data:{detail:'Earlier request failed'}});
            const pair=given.map((name,i)=>({
                from:'given',input:i+1,name,accepted:mode!=='exclude'||i!==0,
                why:mode==='exclude'&&i===0?'Below minimum score':null,
                rank:mode==='rank'&&!i?1:0,quality:mode==='rank'&&!i?'WEBDL-1080p':'Bluray-1080p',
                score:mode==='tie'?100:i===0?125:110,
                reasons:mode==='score'&&i===1?[]:[{text:'Custom format',points:15,stance:'prefer'}],
                current:calls[index].body.title?(i===0?
                    {decision:'upgrade',file:'Sample.mkv',reason:'Better quality'}:
                    {decision:'keep',file:'Sample.mkv',reason:'Cutoff met'}):null
            }));
            if (mode==='risks') {
                pair[0].floor = 95;
                pair[0].uncertain = [{label:'Missing audio', points:-30}];
                pair[0].saved = {score:110,floor:110,rank:0,accepted:true,current:{decision:'keep',reason:'Upgrade step'}};
                pair[0].current={decision:'keep',file:'Signal.mkv',score:75,quality:'Bluray-1080p',rank:0,sameRankTarget:125,reason:'Upgrade step'};
                pair[0].reasons[0].answer='rules';
                pair[1].saved = {score:110,floor:110,rank:0,accepted:true,current:{decision:'upgrade',reason:'Better quality'}};
            }
            if (mode==='stale') compiled.upgradeStep=9999;
            answers[index]({ok:true,data:{compiled,summary:mode==='stale'?'Stale summary':'Movie quality',
                ranking:pair.length?pair.reverse():[{from:'library',file:'Sample.mkv',accepted:true,rank:1,score:100}],
                sample:!pair.length}});
        };
        await MQ.profiles.draw(document.querySelector('#view'),{editable:!imported,
          profiles:{profiles:[profile],rules:[{id:'fixture-rule',name:'Custom format'}]}});
    }""", imported)
    def count():
        return page.evaluate("calls.length")

    mappings = page.locator("[data-mappings]")
    expect(mappings).to_contain_text("Movies · movies · HD")
    expect(mappings).to_contain_text("Assigned on titles")
    expect(mappings).to_contain_text("Movies 4K · ultra · Prior name")
    expect(mappings).to_contain_text("Check for a rename")
    expect(mappings).to_contain_text("Manager unavailable")
    expect(mappings).to_contain_text("Read incomplete")
    if imported:
        expect(mappings.locator("select")).to_have_count(0)
    names = page.locator("#pv-names")
    title = page.locator("#pv-title")
    panel = page.locator(".rl-compare")
    headline = panel.locator("h3")
    releases = "Signal.2025.1080p.WEB-DL-GRP\nSignal.2025.1080p.BluRay-GRP"

    def answer(index, mode):
        page.evaluate("([i,mode])=>reply(i,mode)", [index, mode])

    def next_read():
        before = count()
        page.clock.fast_forward(360)
        assert count() == before + 1

    def fits():
        assert page.evaluate("""() => document.documentElement.scrollWidth <= innerWidth &&
            [...document.querySelectorAll('.rl-compare,.rl-pair,.rl-contender,.rl-ranked,.rl-criteria-body')]
             .every(e=>e.scrollWidth <= e.clientWidth + 1)""")

    # Initial sample must not identify any particular title as the current file.
    answer(0, "sample")
    expect(page.locator(".rl-ranking")).to_contain_text("Sample file")
    expect(panel).to_contain_text("Accepted qualities")
    expect(panel).to_contain_text("400 points")
    expect(panel).to_contain_text("Top preferences")
    title.fill("movie-12")
    names.fill(releases)
    next_read()
    names.fill(releases + ".new")
    answer(1, "stale")
    assert count() == 2
    expect(page.locator(".rl-edit-summary")).not_to_have_text("Stale summary")
    expect(page.locator('[data-q="numbers"]')).not_to_contain_text("9,999")
    expect(panel).to_be_empty()
    expect(page.locator(".rl-ranking")).to_be_empty()
    next_read()
    names.fill(releases)
    answer(2, "error")
    expect(page.locator(".rl-ranking")).to_be_empty()
    next_read()
    answer(3, "rank")
    expect(headline).to_have_text("Release 2 ranks first")
    expect(panel).to_contain_text("Quality step 1 outranks step 2")
    expect(panel.locator('[data-input="1"]')).to_contain_text("Would upgrade")
    expect(panel.locator('[data-input="2"]')).to_contain_text("Cutoff met")
    expect(panel.locator('[data-input="1"] .rl-pair-name').first).to_have_text(releases.splitlines()[0])
    panel.locator(".rl-breakdown summary").first.click()
    expect(panel.locator(".rl-breakdown").first).to_contain_text("+15")
    expect(panel.locator(".rl-breakdown").first).to_contain_text("Custom format")
    fits()
    names.fill(releases + ".2")
    next_read()
    names.fill(releases + ".3")
    next_read()
    answer(5, "tie")
    answer(4, "stale")
    expect(headline).to_have_text("Releases tied")
    expect(page.locator(".rl-edit-summary")).to_have_text("Movie quality")
    names.fill(releases + ".4")
    next_read()
    answer(6, "exclude")
    expect(headline).to_have_text("Release 2 ranks first")
    expect(panel).to_contain_text("Below minimum score")
    fits()
    title.fill("movie-9999")
    next_read()
    answer(7, "missing")
    page.get_by_role("button", name="Compare without title").click()
    next_read()
    answer(8, "score")
    expect(title).to_have_value("")
    expect(names).to_have_value(releases + ".4")
    expect(headline).to_have_text("Release 1 ranks first")
    expect(panel).to_contain_text("15 points ahead")
    expect(panel).to_contain_text("Custom format (+15)")
    expect(panel).to_contain_text("Choose a title")
    expect(panel.locator(".rl-current")).to_have_count(0)
    assert not page.evaluate("MQ.profiles.dirty()")
    expect(page.locator('[data-decision-guide]')).to_contain_text("Minimum score")
    if imported:
        expect(page.locator("[data-thresholds]")).to_have_count(0)
    if not imported:
        page.locator(".rl-name").fill("Unsaved change")
        next_read()
        answer(9, "score")
        numbers = page.locator('[data-q="numbers"]')
        expect(numbers).to_contain_text("400")
        page.locator("[data-discard]").click()
        next_read()
        answer(10, "error")
        expect(numbers).to_contain_text("500")
        expect(numbers).not_to_contain_text("400")
        page.locator(".rl-name").fill("Unsaved change")
        next_read()
        answer(11, "score")
        mappings.locator("select").select_option("ultra:HD")
        expect(mappings).to_contain_text("Add Movies 4K · ultra · HD")
        page.locator('[data-unmanage="ultra:Prior name"]').click()
        expect(mappings).to_contain_text("Remove Movies 4K · ultra · Prior name")
        expect(mappings).to_contain_text("Movies · movies · HD")
        page.locator(".rl-back").click()
        page.get_by_role("button", name="Cancel", exact=True).click()
        expect(page.locator(".rl-name")).to_have_value("Unsaved change")
    assert page.evaluate("""imported=>calls.every(c=>c.method==='POST' && c.path==='/profiles/preview'
        && c.body.profile.more.rules[0].points===15 && !!c.body.profile.scores.ladder===imported)""", imported)
    page.locator('[data-example]').click()
    next_read()
    answer(count()-1, "rank")
    expect(names).to_have_value("Harbor.Light.2024.1080p.WEB-DL.AAC2.0.H.264-GROUP\nHarbor.Light.2024.1080p.BluRay.DTS.5.1.x265-GROUP")
    title.fill("Canceled draft")
    page.locator("[data-clear-test]").click()
    page.clock.fast_forward(330)
    assert page.evaluate("lookups.length") == 0
    title.fill("Signal")
    page.clock.fast_forward(330)
    page.locator('[data-title-choice="12"]').click()
    assert page.evaluate("lookups") == ["/titles?kind=movie&q=Signal&per_page=6"]
    expect(title).to_have_value("12")
    names.fill(releases)
    next_read()
    answer(count()-1, "risks")
    expect(headline).to_have_text("Release 2 ranks first")
    expect(panel).to_contain_text("Missing audio")
    expect(panel).to_contain_text("30 points short")
    expect(panel.locator('[data-input="2"] .rl-change')).to_contain_text("Would upgrade")
    expect(panel.locator('[data-input="2"] .rl-current')).to_contain_text("Keep current file")
    expect(page.locator("[data-use]")).to_contain_text("2 of 2 differ")
    fits()
    shots = os.environ.get("SINGULARR_REVIEW_SCREENSHOTS")
    if shots:
        page.evaluate("window.scrollTo(0,0)")
        page.screenshot(path=Path(shots) / f"profiles-{'dark' if imported else 'light'}-{width}.png")
    panel.locator(".rl-breakdown summary").first.click()
    panel.locator('[data-jump="more"]').click()
    assert page.locator('[data-q="more"]').evaluate("e=>e.open")
    if not imported:
        page.evaluate("MQ.hash.set({tab:'formats'})")
        page.get_by_role("dialog",name="Discard changes?").get_by_role("button",name="Cancel").click()
        expect(page.locator(".rl-name")).to_have_value("Unsaved change")
        assert page.evaluate("MQ.hash.get('tab') || 'profiles'") == 'profiles'
        page.locator("[data-tune-rule]").click()
        page.locator('[name="points"]').fill("-75")
        page.locator("[data-apply-score]").click()
        expect(page.locator("[data-use]")).not_to_contain_text("2 of 2 differ")
        next_read()
        assert page.evaluate("calls.at(-1).body.profile.more.rules[0].points === -75 && calls.at(-1).body.profile.more.rules[0].stance === 'avoid'")
        answer(count()-1, "score")
        page.locator("[data-thresholds]").click()
        page.locator('[name="minimum"]').fill("75")
        page.locator('[name="cutoff"]').fill("50")
        page.locator('[data-apply-score]').click()
        expect(page.locator('[data-score-form] [role=alert]')).to_contain_text("cutoff")
        page.locator('[name="cutoff"]').fill("125")
        page.locator('[data-apply-score]').click()
        next_read()
        assert page.evaluate("calls.at(-1).body.profile.scores.minimum === 75 && calls.at(-1).body.profile.scores.cutoff === 125")
        answer(count()-1, "score")
        # Keep all preview calls isolated. Hold one separate fake save, then fail it.
        page.evaluate("""() => {
          const preview=MQ.send;
          window.saves=0;
          MQ.send=(method,path,data)=>method==='PUT' ? new Promise(resolve=>{
              saves++; window.failSave=()=>resolve({ok:false,status:409,data:{detail:'Changed'}})
            }) : preview(method,path,data);
        }""")
        page.locator("[data-save]").click()
        assert page.locator(".rl-editor").evaluate("e=>e.inert")
        page.evaluate("document.querySelector('[data-save]').click(); MQ.hash.set({tab:'lists'})")
        assert page.evaluate("saves === 1 && !MQ.hash.get('tab')")
        page.evaluate("failSave()")
        expect(page.locator('.rl-problem')).to_contain_text("Changed")
        assert page.evaluate("MQ.profiles.dirty()")
        page.locator(".rl-back").click()
        page.get_by_role("dialog").get_by_role("button", name="Discard", exact=True).click()
        assert not page.evaluate("MQ.profiles.dirty()")
    assert page.evaluate("calls.every(c=>c.method==='POST' && c.path==='/profiles/preview')")
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in map(int, os.environ.get("WIDTHS", "1280,1366,1440,1600,1920").split(",")):
                    for imported in (True, False):
                        exercise(browser, f"http://127.0.0.1:{server.server_port}", width, imported)
                    print(f"{width}px passed imported and custom comparisons, stale answers and a simulated failed save", flush=True)
                browser.close()
        finally:
            server.shutdown()
