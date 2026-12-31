# The summary at the end of a gate run, so that a builder reads one short block and not the log:
# each step that failed with its exit status and time; under it the failing tests, each with the
# place and the first line of its panic (and the `left` and `right` of an assertion), the compile
# errors and lints with their places, the files whose formatting differs, or the step's last lines;
# what changed in the OpenAPI document with the commands that write the new one; and the result.
#
#   awk -v took=<s> [-v mode=quick] [-v stopped=1] [-v root=<dir>/] -f tools/gate_summary.awk \
#       <steps> <log>...
#     tools/gate.sh at its end. <steps>: a line per step, tab separated: kind (test, build, fmt or
#     other), exit status, seconds, name, the file that holds its output. Then the files of the
#     steps that failed. root: the folder whose path leads the names rustfmt prints.
#   awk -v job=1 -f tools/gate_summary.awk <job log>
#     a job's whole log, also with the runner's time stamps and BuildKit's step prefixes: the
#     gate's summary when the log holds one, else what the log shows of failing tests, compile
#     errors and the OpenAPI document, else nothing.
#
# A test that fails in two steps (the app's tests run with and without the extra features) is
# named once. POSIX awk only: the check stage's awk is mawk (no interval expressions, no gawk
# functions). Run it with LC_ALL=C: a cut line then counts bytes in every awk.

BEGIN {
    FS = "\t"
    CUT = 300        # the longest message shown for a test or an error
    MAX_TESTS = 30   # the failing tests named in all
    MAX_ERRORS = 8   # the compile errors named for a step
    MAX_FILES = 8    # the files named for a step's formatting
    if (root == "") root = "/build/"
    st = 0
}

function clean(s) {
    sub(/\r$/, "", s)
    gsub(/\033\[[0-9;]*[A-Za-z]/, "", s)
    sub(/^[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9:.]+Z /, "", s)
    return s
}

function cut(s, n,    i) {
    if (length(s) <= n) return s
    n -= 3
    # At a space when there is one near the end, so that no character of several bytes is split.
    for (i = n; i > n - 24 && i > 1; i--) {
        if (substr(s, i, 1) == " ") { n = i - 1; break }
    }
    return substr(s, 1, n) "..."
}

function plural(n, one, many) { return n " " (n == 1 ? one : many) }

function start_step(n) {
    flush_error()
    st = n; b = 0; sec = ""; secstate = 0; want_cause = 0
    tail1 = ""; tail2 = ""; tail3 = ""
}

# "     Running unittests src/lib.rs (target/debug/build/singularr/<hash>/out/singularr-<hash>)",
# or ".../deps/singularr-<hash>": the package and the source of the test binary.
function running_label(s,    src, path, pkg) {
    src = s
    sub(/^ *Running (unittests )?/, "", src)
    sub(/ \(.*$/, "", src)
    path = s
    sub(/^[^(]*\(/, "", path)
    sub(/\)[ \t]*$/, "", path)
    pkg = ""
    if (match(path, /\/build\/[^\/]+\/[0-9a-f]+\/out\//)) {
        pkg = substr(path, RSTART + 7, RLENGTH - 7)
        sub(/\/.*$/, "", pkg)
    }
    if (pkg == "") {
        pkg = path
        sub(/^.*\//, "", pkg)
        sub(/-[0-9a-f]+$/, "", pkg)
    }
    return pkg " " src
}

function flush_error() {
    if (pend != "") add_error(pend, "")
    pend = ""
}

function add_error(msg, loc,    k) {
    k = msg SUBSEP loc
    if ((st SUBSEP k) in eseen) return
    eseen[st SUBSEP k] = 1
    ne[st]++
    emsg[st, ne[st]] = msg
    eloc[st, ne[st]] = loc
}

# A line of a failure's own output, under "---- <test> stdout ----".
function section(s,    k, x) {
    k = st SUBSEP b SUBSEP sec
    if (secstate == 0 && s ~ /^thread '.*panicked at /) {
        x = s
        sub(/^.* panicked at /, "", x)
        sub(/:$/, "", x)
        d_at[k] = x
        secstate = 1
        return
    }
    if (secstate == 1) {
        d_msg[k] = s
        # A compiler diagnostic can quote the same message. Read it only
        # from the first panic line of the document comparison.
        if (pin == "" && sec == "api::routes::tests::the_openapi_document_is_the_pinned_one" &&
            index(s, "the OpenAPI document is not the committed one (") == 1) {
            x = s
            sub(/^the OpenAPI document is not the committed one [(][^)]*[)]: /, "", x)
            pin = x
        }
        secstate = 2
        return
    }
    if (secstate == 2) {
        if (s ~ /^  left: / || s ~ /^ right: /) {
            x = s
            sub(/^ +/, "", x)
            d_msg[k] = d_msg[k] " | " x
        } else if (s ~ /^note: / || s ~ /^stack backtrace:/) {
            secstate = 3
        }
        return
    }
    if (secstate == 0 && s != "") {
        if (!(k in d_first)) d_first[k] = s
        if (s ~ /^Error: / && !(k in d_err)) d_err[k] = s
    }
}

function scan(s,    x, n) {
    if (want_cause == 1 && s == "Caused by:") { want_cause = 2; return }
    if (want_cause == 2 && s != "") {
        x = s
        sub(/^ +/, "", x)
        bcause[st, b] = x
        want_cause = 0
        return
    }
    if (want_cause == 1 && s != "") want_cause = 0

    # A test binary starts.
    if (s ~ /^ *Running .*\(.*\)[ \t]*$/) {
        b++; nbin[st] = b; blabel[st, b] = running_label(s); sec = ""
        return
    }
    if (s ~ /^ *Doc-tests [^ ]+$/) {
        b++; nbin[st] = b
        x = s
        sub(/^ *Doc-tests /, "", x)
        blabel[st, b] = x " doc tests"
        sec = ""
        return
    }
    # A failing test, then its own output.
    if (s ~ /^test .* \.\.\. FAILED$/) {
        x = s
        sub(/^test /, "", x)
        sub(/ \.\.\. FAILED$/, "", x)
        sub(/ - should panic$/, "", x)
        nt[st]++
        tname[st, nt[st]] = x
        tbin[st, nt[st]] = b
        bfailed[st, b]++
        return
    }
    if (s ~ /^---- .* stdout ----$/) {
        sec = s
        sub(/^---- /, "", sec)
        sub(/ stdout ----$/, "", sec)
        sub(/ - should panic$/, "", sec)
        secstate = 0
        return
    }
    if (s == "failures:" || s ~ /^test result: /) sec = ""
    if (sec != "") { section(s); return }

    # cargo names the test binary that failed, as the arguments that run it again alone.
    if (s ~ /^error: (test|doctest) failed, to rerun pass `/) {
        x = s
        sub(/^[^`]*`/, "", x)
        sub(/`.*$/, "", x)
        blabel[st, b] = x
        brerun[st, b] = 1
        want_cause = 1
        return
    }
    # Compile errors and lints (clippy's warnings are errors): the message, then its place.
    if (s ~ /^error(\[E[0-9]+\])?: /) {
        flush_error()
        if (s ~ /^error: could not compile `/) {
            x = s
            sub(/^error: could not compile /, "", x)
            sub(/ due to .*$/, "", x)
            gsub(/`/, "", x)
            if (!((st SUBSEP x) in useen)) {
                useen[st SUBSEP x] = 1
                nu[st]++
                unit[st, nu[st]] = x
            }
            return
        }
        if (s ~ /^error: ([0-9]+ targets? failed|aborting due to|build failed)/) return
        pend = s
        return
    }
    if (s ~ /^warning: /) flush_error()
    if (pend != "" && s ~ /^ *--> /) {
        x = s
        sub(/^ *--> /, "", x)
        add_error(pend, x)
        pend = ""
        return
    }
    # rustfmt: "Diff in <path>:<line>:" (older: "Diff in <path> at line <line>:").
    if (s ~ /^Diff in .*:[0-9]+:$/ || s ~ /^Diff in .* at line [0-9]+:$/) {
        x = s
        sub(/^Diff in /, "", x)
        sub(/:$/, "", x)
        sub(/ at line /, ":", x)
        if (index(x, root) == 1) x = substr(x, length(root) + 1)
        n = x
        sub(/:[0-9]+$/, "", n)
        if (!((st SUBSEP n) in fseen)) {
            fseen[st SUBSEP n] = 1
            nf[st]++
            fmtf[st, nf[st]] = x
        }
        return
    }
    if (s != "" && s !~ /^ *(Compiling|Checking|Finished|Running|Downloaded|Downloading|Blocking|Locking|Updating) /) {
        tail1 = tail2; tail2 = tail3; tail3 = s
        ntail[st]++
        lastl[st, 1] = tail1; lastl[st, 2] = tail2; lastl[st, 3] = tail3
    }
}

# What one step shows; the tests and errors already named for an earlier step are counted.
function show_step(i,    j, k, key, same, lab, shown, n, line) {
    shown = 0
    same = 0
    for (j = 1; j <= nt[i]; j++) {
        lab = blabel[i, tbin[i, j]]
        key = lab SUBSEP tname[i, j]
        if (key in tseen) { same++; continue }
        tseen[key] = 1
        ntests++
        if (tname[i, j] ~ /the_openapi_document_is_the_pinned_one$/) pin_test = 1
        else other_test = 1
        if (listed >= MAX_TESTS) { unlisted++; continue }
        listed++
        shown = 1
        print "  " tname[i, j] (lab != "" ? "  (" lab ")" : "")
        k = i SUBSEP tbin[i, j] SUBSEP tname[i, j]
        if (k in d_at) print "    at " d_at[k] ": " cut(d_msg[k], CUT)
        else if (k in d_err) print "    " cut(d_err[k], CUT)
        else if (k in d_first) print "    " cut(d_first[k], CUT)
    }
    if (same > 0) {
        print "  and " plural(same, "failing test", "failing tests") " named above"
        shown = 1
    }
    for (j = 1; j <= nbin[i]; j++) {
        if (brerun[i, j] && !bfailed[i, j]) {
            line = "  " blabel[i, j] ": the test binary failed with no failing test"
            if (bcause[i, j] != "") line = line ": " cut(bcause[i, j], 200)
            print line
            shown = 1
            other_test = 1
        }
    }
    same = 0
    n = 0
    for (j = 1; j <= ne[i]; j++) {
        key = emsg[i, j] SUBSEP eloc[i, j]
        if (key in errseen) { same++; continue }
        errseen[key] = 1
        nerrors++
        if (n >= MAX_ERRORS) continue
        n++
        print "  " cut(emsg[i, j], CUT)
        if (eloc[i, j] != "") print "    at " eloc[i, j]
        shown = 1
    }
    if (ne[i] - same > n) print "  and " plural(ne[i] - same - n, "more error", "more errors")
    if (same > 0) {
        print "  and " plural(same, "error", "errors") " named above"
        shown = 1
    }
    if (nu[i] > 0) {
        line = "  did not compile: " unit[i, 1]
        for (j = 2; j <= nu[i]; j++) line = line ", " unit[i, j]
        print line
        shown = 1
    }
    if (nf[i] > 0) {
        line = "  formatting differs: " fmtf[i, 1]
        for (j = 2; j <= nf[i] && j <= MAX_FILES; j++) line = line ", " fmtf[i, j]
        if (nf[i] > MAX_FILES) line = line " and " plural(nf[i] - MAX_FILES, "more file", "more files")
        print line "  (cargo fmt --all sets it)"
        shown = 1
    }
    if (!shown && ntail[i] > 0) {
        for (j = 1; j <= 3; j++) if (lastl[i, j] != "") print "  " cut(lastl[i, j], CUT)
    }
}

function show_pin(only) {
    if (pin == "") return
    if (only) print "the OpenAPI pin: the document changed and nothing else failed: " cut(pin, 3 * CUT)
    else print "the OpenAPI pin: the document changed: " cut(pin, 3 * CUT)
    print "  If the change is meant, write the new document (server/tests/fixtures/openapi.json) from the clone's root and commit it:"
    print "  SINGULARR_OPENAPI_OUT=server/tests/fixtures/openapi.json cargo test --locked -p singularr --lib --no-default-features --features ssr -- --exact api::routes::tests::the_openapi_document_is_the_pinned_one"
    print "  In the private workspace you can also run bash tools/warm.sh pin."
}

# tools/gate.sh: the list of steps first, then the logs of those that failed.
!job && FILENAME == ARGV[1] {
    nstep++
    kind[nstep] = $1
    rc[nstep] = $2
    secs[nstep] = $3
    sname[nstep] = $4
    stepof[$5] = nstep
    next
}
!job {
    if (FNR == 1) start_step(stepof[FILENAME])
    if (st > 0) scan(clean($0))
    next
}

# A job's log: lines BuildKit streamed carry "#<step> <seconds> ". Its error report at the end
# repeats the last lines with the seconds alone; those are read as any other line.
{
    if (FNR == 1) {
        nstep = 1; kind[1] = "test"; rc[1] = 1; sname[1] = "the job's log"
        start_step(1)
    }
    ln = clean($0)
    streamed = 0
    if (ln ~ /^#[0-9]+ [0-9.]+( |$)/) {
        streamed = 1
        sub(/^#[0-9]+ [0-9.]+ ?/, "", ln)
    }
    if (streamed && ln ~ /^==== summary of the (gate|quick check)/) { nb = 0; inblock = 1; done = 0 }
    if (inblock && streamed) {
        blk[++nb] = ln
        if (ln ~ /^(GATE|QUICK)_(OK|FAILED)/) { inblock = 0; done = 1 }
    }
    scan(ln)
}

END {
    flush_error()
    if (job) {
        if (done) {
            for (si = 1; si <= nb; si++) print blk[si]
        } else if (nt[1] > 0 || ne[1] > 0 || nf[1] > 0 || nu[1] > 0 || pin != "") {
            print "==== no summary of the gate in this log; the failures it shows:"
            show_step(1)
            show_pin(0)
        }
        exit
    }
    failed = 0
    for (si = 1; si <= nstep; si++) if (rc[si] != 0) failed++
    print (mode == "quick" ? "==== summary of the quick check" : "==== summary of the gate")
    if (failed == 0) print "every step passed: " plural(nstep, "step", "steps")
    others = 0
    for (si = 1; si <= nstep; si++) {
        if (rc[si] == 0) continue
        out = "failed step: " sname[si] ", exit " rc[si] " after " secs[si] " s"
        if (nt[si] > 0) out = out ", " plural(nt[si], "failing test", "failing tests")
        print out
        show_step(si)
        if (kind[si] != "test" || nt[si] == 0 || ne[si] > 0) others = 1
    }
    if (unlisted > 0) print "  and " plural(unlisted, "more failing test", "more failing tests") ": the job's log has each one"
    show_pin(pin_test && !other_test && !others && ntests == 1)
    if (mode == "quick") {
        if (failed == 0) print "QUICK_OK in " took " s: only the OpenAPI pin test ran, so this is no gate"
        else print "QUICK_FAILED in " took " s: " failed " of " plural(nstep, "step", "steps") " failed"
    } else if (failed == 0) {
        print "GATE_OK in " took " s"
    } else {
        out = "GATE_FAILED in " took " s: " failed " of " plural(nstep, "step", "steps") " failed"
        if (ntests > 0) out = out ", " plural(ntests, "failing test", "failing tests")
        if (stopped) out = out "; no step ran after it"
        print out
    }
}
