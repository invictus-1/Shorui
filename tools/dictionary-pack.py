"""Makes the Japanese dictionary Shorui downloads: python tools/dictionary-pack.py <JMdict_e.gz> <out> <number>

JMdict_e.gz is the English edition of JMdict from https://www.edrdg.org. The same file always gives the same pack, byte
for byte with the same Python. At the end it prints the lines for src/neural.rs and src/cache_guard.rs. Uploads nothing.
The number goes up with every new list: 1 was the one of 2026-12-25. README.md, "A newer word list", has the steps.

Only the English meanings are taken: those in other languages have other owners.

The file is read line by line, not by an XML library: only the short names its own head explains (<!ENTITY n "noun">)
and the five every XML file has are put in, nothing is ever fetched, and any line that isn't as expected ends the run.
What the pack looks like is written in src/dictionary/pack.rs, which reads it.
"""
import gzip, hashlib, itertools, pathlib, re, struct, sys, unicodedata, zipfile, zlib

MAGIC = b'SHJMD01\n'
MOST = 400 << 20
ENTRIES, KEYS = 256, 512  # in one packed block
NOTICE = '''Japanese dictionary for Shorui

This package uses the JMdict/EDICT dictionary files. These files are the property of the Electronic Dictionary
Research and Development Group, and are used in conformance with the Group's licence.

Copyright (C) James William Breen and the Electronic Dictionary Research and Development Group.
Licence: Creative Commons Attribution-ShareAlike 4.0 International (CC BY-SA 4.0).

  The project: https://www.edrdg.org/wiki/index.php/JMdict-EDICT_Dictionary_Project
  The group's licence: https://www.edrdg.org/edrdg/licence.html
  Creative Commons Attribution-ShareAlike 4.0: https://creativecommons.org/licenses/by-sa/4.0/

jmdict-{number}.bin was converted by Shorui's tools/dictionary-pack.py from JMdict_e, edition of {made}
(SHA-256 {sha}).
Changed: put into another, compact form, with only the English meanings; cross-references, sources of loanwords
and the sequence numbers are left out. It is under the same licence, CC BY-SA 4.0. Shorui claims no copyright on it.

The Electronic Dictionary Research and Development Group has nothing to do with Shorui and doesn't endorse it.
There is no warranty of any kind.
'''
LINE = re.compile(r'<(\w+)((?: [\w:]+="[^"<&]*")*)>([^<>]*)</\1>|<(/?)(\w+)>|<(\w+)((?: [\w:]+="[^"<&]*")*)/>')
XML = {'amp': '&', 'lt': '<', 'gt': '>', 'quot': '"', 'apos': "'"}
# Forms that are only there to be found, and those that are unusual.
HIDDEN, ODD = {'sK', 'sk'}, {'iK', 'ik', 'io', 'oK', 'ok', 'rK', 'rk'}


def varint(n):
    out = bytearray()
    while n > 127:
        out.append(n & 127 | 128)
        n >>= 7
    out.append(n)
    return bytes(out)


def text(s):
    b = s.encode()
    return varint(len(b)) + b


def numbers(all):
    return varint(len(all)) + b''.join(map(varint, all))


def folded(s):
    """As a word is looked up: one width, small letters, hiragana. `folded` in src/dictionary/pack.rs does the same."""
    s = unicodedata.normalize('NFKC', s).lower()
    return ''.join(chr(ord(c) - 0x60) if 'ァ' <= c <= 'ヶ' or c in 'ヽヾ' else c for c in s if not c.isspace())


def common(marks):
    """How common a form is, 0 to 100, from the lists of common words it is in."""
    rank = 0
    for m in marks:
        if m.startswith('nf'):
            rank = max(rank, 100 - int(m[2:]))
        else:
            rank = max(rank, {'ichi1': 80, 'news1': 60, 'spec1': 60, 'gai1': 60, 'ichi2': 30, 'news2': 30, 'spec2': 30, 'gai2': 30}[m])
    return min(rank + 10 * (len(marks) > 2), 100)


def entries(lines, names):
    """The entries, each as a list of (element, attributes, text) between its beginning and its end."""
    def filled(s):
        def one(m):
            if m[1] not in names and m[1] not in XML:
                raise SystemExit(f'unknown name &{m[1]};')
            return m[0] if m[1] in names else XML[m[1]]
        if '&' in re.sub(r'&([\w-]+);', '', s):
            raise SystemExit(f'a lone & in {s!r}')
        return s if s.startswith('&') and s.endswith(';') and s[1:-1] in names else re.sub(r'&([\w-]+);', one, s)
    inside = None
    for line in lines:
        line = line.strip()
        if not line or line in ('<JMdict>', '</JMdict>') or (inside is None and re.fullmatch(r'<!--[^<>]*-->', line)):
            continue
        m = LINE.fullmatch(line)
        if not m:
            raise SystemExit(f'not understood: {line[:200]!r}')
        if m[5] == 'entry':
            if m[4]:
                yield inside
                inside = None
            else:
                assert inside is None
                inside = []
        else:
            tag, attributes, inner = (m[1], m[2], filled(m[3])) if m[1] else (m[6], m[7], '') if m[6] else (m[4] + m[5], '', '')
            assert inside is not None, line
            inside.append((tag, attributes, inner))
    assert inside is None


def head(f):
    """The names the head of the file explains, and the day it was made."""
    names, made = {}, None
    for line in f:
        if m := re.match(r'<!ENTITY ([\w-]+) "([^"<&%]*)">\s*$', line):
            assert names.setdefault(m[1], m[2]) == m[2]
        elif line.startswith('<!ENTITY'):
            raise SystemExit(f'not understood: {line!r}')
        elif line.strip() == '<JMdict>':
            return names
    raise SystemExit('no dictionary in it')


def read(entry, tag):
    """One entry, packed, and the words it is found by."""
    kanji, kana, senses = [], [], []
    for name, attributes, s in entry:
        # A kind or note: the short name, as the pack has a list of them.
        short = lambda: s[1:-1] if s.startswith('&') else sys.exit(f'{name} is {s!r}')
        if name == 'k_ele':
            kanji.append(now := {'s': '', 'inf': set(), 'pri': [], 'only': [], 'alone': False})
        elif name == 'r_ele':
            kana.append(now := {'s': '', 'inf': set(), 'pri': [], 'only': [], 'alone': False})
        elif name == 'sense':
            senses.append(now := {'pos': [], 'k': [], 'r': [], 'notes': [], 'inf': [], 'gloss': []})
        elif name in ('keb', 'reb'):
            now['s'] = s
        elif name in ('ke_inf', 're_inf'):
            now['inf'].add(short())
        elif name in ('ke_pri', 're_pri'):
            now['pri'].append(s)
        elif name == 're_restr':
            now['only'].append(s)
        elif name == 're_nokanji':
            now['alone'] = True
        elif name == 'pos':
            now['pos'].append(tag(short()))
        elif name in ('misc', 'field', 'dial'):
            now['notes'].append(tag(short()))
        elif name == 's_inf':
            now['inf'].append(s)
        elif name in ('stagk', 'stagr'):
            now[name[4]].append(s)
        elif name == 'gloss':
            if any(lang != 'eng' for lang in re.findall(r'xml:lang="([^"]*)"', attributes)):
                continue
            kind = re.search(r'g_type="(\w+)"', attributes)
            assert '\n' not in s
            now['gloss'].append({'lit': 'lit. ', 'fig': 'fig. '}.get(kind[1], '') + s if kind else s)
        elif name not in ('ent_seq', 'xref', 'ant', 'lsource', '/k_ele', '/r_ele', '/sense'):
            raise SystemExit(f'unknown element {name}')
    place = {k['s']: i for i, k in enumerate(kanji)}
    sound = {r['s']: i for i, r in enumerate(kana)}
    form = lambda f, alone: bytes([bool(f['inf'] & HIDDEN) | bool(f['inf'] & ODD) << 1 | alone << 2, common(f['pri'])]) + text(f['s'])
    out = varint(len(kanji)) + b''.join(form(k, False) for k in kanji)
    out += varint(len(kana)) + b''.join(form(r, r['alone']) + numbers([place[k] for k in r['only']]) for r in kana)
    senses = [s for s in senses if s['gloss']]
    assert kana and senses
    out += varint(len(senses))
    kinds = []
    for s in senses:
        # One without a kind has that of the one before.
        kinds = s['pos'] or kinds
        out += numbers(kinds) + numbers(s['notes']) + numbers([place[k] for k in s['k']]) + numbers([sound[r] for r in s['r']])
        out += text('; '.join(s['inf'])) + text('\n'.join(s['gloss']))
    return out, {folded(f['s']) for f in kanji + kana}


def packed(b):
    z = zlib.compressobj(9, zlib.DEFLATED, -15, 9)
    return z.compress(b) + z.flush()


def blocks(all):
    """Packed blocks, one after the other, and where each begins and the last ends."""
    all = [packed(b) for b in all]
    return b''.join(all), list(itertools.accumulate(map(len, all), initial=0))


def main(source, out, number):
    number = int(number)
    NAME = f'shorui-dictionary-ja-{number}.zip'
    raw = pathlib.Path(source).read_bytes()
    with gzip.open(source) as f:
        whole = f.read(MOST + 1)
    assert len(whole) <= MOST
    made = re.search(rb'<!-- JMdict created: (\d{4}-\d\d-\d\d) -->', whole)[1].decode()
    lines = iter(whole.decode('utf-8').split('\n'))
    names = head(lines)
    tags = {}
    items, keys = [], {}
    for n, entry in enumerate(entries(lines, names)):
        data, found = read(entry, lambda t: tags.setdefault(t, len(tags)))
        items.append(data)
        for k in found:
            keys.setdefault(k, []).append(n)
    # In the order of their bytes, as the reader compares them.
    order = sorted((k.encode(), ids) for k, ids in keys.items())
    parts, firsts = [], []
    for at in range(0, len(order), KEYS):
        before, block = b'', b''
        for k, ids in order[at:at + KEYS]:
            same = next((i for i, (a, b) in enumerate(zip(before, k)) if a != b), min(len(before), len(k)))
            block += varint(same) + varint(len(k) - same) + k[same:] + numbers([b - a for a, b in zip([0] + ids, ids)])
            before = k
        firsts.append(order[at][0])
        parts.append(block)
    key_data, key_at = blocks(parts)
    entry_data, entry_at = blocks([b''.join(varint(len(e)) + e for e in items[at:at + ENTRIES]) for at in range(0, len(items), ENTRIES)])
    longest = max(len(k) for k in keys)
    u32 = lambda all: struct.pack(f'<{len(all)}I', *all)
    front = MAGIC + made.encode() + b'\0\0' + u32([longest, len(tags), len(items), ENTRIES, len(entry_at) - 1, len(key_at) - 1])
    front += b''.join(text(t) + text(names[t]) for t in tags) + b''.join(varint(len(k)) + k for k in firsts) + u32(entry_at) + u32(key_at)
    book = front + entry_data + key_data
    files = {f'JMDICT-LICENCE-{number}.txt': NOTICE.format(made=made, sha=hashlib.sha256(raw).hexdigest(), number=number).encode(), f'jmdict-{number}.bin': book}
    out = pathlib.Path(out)
    out.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(out / NAME, 'w', zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name in sorted(files):
            info = zipfile.ZipInfo(name, (2026, 12, 25, 0, 0, 0))
            info.compress_type, info.create_system, info.external_attr = zipfile.ZIP_DEFLATED, 0, 0
            z.writestr(info, files[name])
    data = (out / NAME).read_bytes()
    whole = hashlib.sha256(data).hexdigest()
    print(f'made {made}: {len(items)} entries, {len(keys)} words, {len(tags)} short names, longest {longest}')
    print(f'    Edition {{\n        pack: Pack {{\n            file: "{NAME}",\n            sha256: "{whole}",\n            bytes: {len(data)},\n            release: SECOND,\n        }},\n        file: "jmdict-{number}.bin",\n        made: "{made}",\n    }},')
    for n in sorted(files):
        print(f'    (\n        "{NAME}",\n        "{n}",\n        {len(files[n])},\n        "{hashlib.sha256(files[n]).hexdigest()}",\n    ),')
    print(f'    (\n        "{NAME}.ok",\n        "{whole}",\n    ),')
    print(f'{whole}  {len(data):>10}  {NAME}')


main(*sys.argv[1:])
