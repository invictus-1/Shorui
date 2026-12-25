"""Tries tools/dictionary-pack.py with small made-up lists: python tools/dictionary-pack-test.py

A good one gives the same pack twice. One that wants something from outside, or isn't as expected, ends the run and
leaves no pack.
"""
import gzip, pathlib, subprocess, sys, tempfile

TOOL = pathlib.Path(__file__).with_name('dictionary-pack.py')
HEAD = '''<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE JMdict [
<!ELEMENT JMdict (entry*)>
<!ENTITY n "noun (common)">
%s]>
<!-- JMdict created: 2026-01-01 -->
<JMdict>
'''
ENTRY = '''<entry>
<ent_seq>1</ent_seq>
<k_ele>
<keb>書類</keb>
<ke_pri>ichi1</ke_pri>
</k_ele>
<r_ele>
<reb>しょるい</reb>
</r_ele>
<sense>
<pos>&n;</pos>
<gloss>%s</gloss>
</sense>
</entry>
'''
GOOD = HEAD % '' + ENTRY % 'documents &amp; papers' + '</JMdict>\n'
BAD = {
    'a file from outside': HEAD % '<!ENTITY x SYSTEM "file:///C:/made-up.txt">\n' + ENTRY % '&x;' + '</JMdict>\n',
    'an address': HEAD % '<!ENTITY x PUBLIC "x" "https://made-up.invalid/x">\n' + ENTRY % 'a' + '</JMdict>\n',
    'a name made of names': HEAD % '<!ENTITY x "&n;&n;&n;">\n' + ENTRY % '&x;' + '</JMdict>\n',
    'a name nobody explained': HEAD % '' + ENTRY % '&x;' + '</JMdict>\n',
    'a lone &': HEAD % '' + ENTRY % 'a & b' + '</JMdict>\n',
    'an unknown element': HEAD % '' + (ENTRY % 'a').replace('<ent_seq>1</ent_seq>', '<script>1</script>') + '</JMdict>\n',
    'half a line': HEAD % '' + (ENTRY % 'a').replace('</gloss>', '') + '</JMdict>\n',
    'a second element in a line': HEAD % '' + ENTRY % 'a</gloss><gloss>b' + '</JMdict>\n',
    'an entry cut short': HEAD % '' + (ENTRY % 'a').rsplit('</entry>', 1)[0],
    'no dictionary': HEAD.replace('<JMdict>\n', '') % '',
}


def run(folder, name, text):
    source, out = folder / f'{name}.gz', folder / f'{name}-out'
    source.write_bytes(gzip.compress(text.encode()))
    r = subprocess.run([sys.executable, '-I', '-X', 'utf8', TOOL, source, out], capture_output=True, text=True, encoding='utf-8', timeout=60)
    pack = out / 'shorui-dictionary-ja-1.zip'
    return r, pack.read_bytes() if pack.exists() else None


with tempfile.TemporaryDirectory(prefix='dictionary-pack-') as d:
    d, wrong = pathlib.Path(d), []
    (r, one), (_, two) = run(d, 'one', GOOD), run(d, 'two', GOOD)
    if not one or one != two or '1 entries, 2 words' not in r.stdout:
        wrong.append(f'a good one: {r.stdout} {r.stderr}')
    for n, (what, text) in enumerate(BAD.items()):
        r, pack = run(d, str(n), text)
        if r.returncode == 0 or pack:
            wrong.append(what)
    print('\n'.join(f'FAILED {w}' for w in wrong) or f'ok: a good one and {len(BAD)} bad ones')
    sys.exit(bool(wrong))
