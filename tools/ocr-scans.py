"""Makes made-up scans for measuring the reading of scanned pages: python -X utf8 tools/ocr-scans.py <out> [sizes]

A page in each language, twice: `good` (200 dots an inch, level, a little grain) and `poor` (110 dots, 1 degree askew,
grey ink, grain, JPEG). Beside each PDF lies the text that is on it. The same call always draws the same pages. Needs
PyMuPDF, numpy and Pillow, and the fonts of Windows. `cargo test languages_read -- --ignored --nocapture` reads them.
"""
import io, pathlib, sys

import fitz, numpy
from PIL import Image, ImageFilter

FONTS = pathlib.Path('C:/Windows/Fonts')
LATIN, KOREAN = ['arial.ttf', 'times.ttf'], ['malgun.ttf', 'malgunsl.ttf']
JAPANESE, CHINESE, TAIWAN = ['YuGothR.ttc', 'yumin.ttf'], ['msyh.ttc', 'simsun.ttc'], ['msjh.ttc', 'msjhl.ttc']
TEXTS = {
    'en': (LATIN, 'The lantern hung beside the river until the morning came, and the boats went out again, one after the other. In 1908 there were 46 of them; by 1931 only 7 were left, and nobody knew who had tied them there. Mrs. Quill keeps the key (ask at No. 19), while her brother mends the ladders for 12.50 a day.'),
    'de': (LATIN, 'Die Laterne hing über dem Fluß, bis der Morgen kam und die Boote wieder hinausfuhren. Im Jahr 1908 waren es 46, später nur noch 7, und niemand wußte, wem sie gehörten. Frau Köhler hütet den Schlüssel (bitte bei Nr. 19 läuten), während ihr Bruder für 12,50 Mark am Tag die Äpfel pflückt. Öffnungszeiten täglich außer Sonntag.'),
    'fr': (LATIN, "La lanterne resta près de la rivière jusqu'au matin, puis les bateaux sortirent à nouveau, l'un après l'autre. En 1908 il y en avait 46 ; plus tard, il n'en restait que 7. Où sont passés les autres ? Le gardien a reçu une lettre à ce sujet, mais l'été était déjà fini et la forêt brûlait. Entrée : 12,50 francs."),
    'es': (LATIN, 'La linterna colgó junto al río hasta que llegó la mañana y los barcos volvieron a salir. En 1908 había 46; después sólo quedaron 7, y nadie sabía quién los había atado allí. ¿Dónde está la llave? La señora Núñez la guarda en el número 19. ¡Cuidado con el escalón! El niño pagó 12,50 pesetas por el pingüino de madera.'),
    'pl': (LATIN, 'Latarnia wisiała nad rzeką aż do rana, a potem łodzie znów wypłynęły, jedna za drugą. W roku 1908 było ich 46, później zostało tylko 7 i nikt nie wiedział, kto je tam przywiązał. Klucz trzyma pani Żółkiewska, proszę dzwonić pod numer 19. Jej brat naprawia drabiny i zbiera gruszki. Wstęp: 12,50 zł za dzień.'),
    'cs': (LATIN, 'Lucerna visela u řeky až do rána a potom lodě zase vypluly, jedna za druhou. V roce 1908 jich bylo 46, později zůstalo jen 7 a nikdo nevěděl, kdo je tam přivázal. Klíč má paní Růžičková, zvoňte prosím u čísla 19. Její bratr opravuje žebříky a češe hrušky. Vstupné činí 12,50 koruny na celý den.'),
    'tr': (LATIN, 'Fener sabaha kadar ırmağın kıyısında asılı kaldı, sonra tekneler birer birer yeniden açıldı. 1908 yılında 46 tane vardı; sonra yalnızca 7 tane kaldı ve onları oraya kimin bağladığını kimse bilmiyordu. Anahtar Gülşen Hanımda, lütfen 19 numaraya sorun. Kardeşi merdivenleri onarıyor. Giriş günlük 12,50 lira, çocuklara ücretsiz.'),
    'sv': (LATIN, 'Lyktan hängde vid ån tills morgonen kom och båtarna gick ut igen, en efter en. År 1908 fanns det 46 av dem, senare var bara 7 kvar och ingen visste vem som hade bundit dem där. Fru Sjöberg har nyckeln, fråga i nummer 19. Hennes bror lagar stegarna och plockar äpplen. Inträde 12,50 kronor för en hel dag.'),
    'ru': (LATIN, 'Фонарь висел у реки до самого утра, а потом лодки снова вышли одна за другой. В 1908 году их было 46, позже осталось только 7, и никто не знал, кто их там привязал. Ключ хранится у госпожи Щукиной, звоните в дом № 19. Её брат чинит лестницы и собирает яблоки. Вход стоит 12,50 рубля в день, для детей бесплатно.'),
    'uk': (LATIN, 'Ліхтар висів біля річки до самого ранку, а потім човни знову вийшли один за одним. У 1908 році їх було 46, пізніше залишилося тільки 7, і ніхто не знав, хто їх там прив’язав. Ключ має пані Їжакевич, дзвоніть до будинку 19. Її брат лагодить драбини і збирає ґрунтові зразки. Вхід коштує 12,50 гривні на день.'),
    'bg': (LATIN, 'Фенерът висеше край реката до сутринта, а после лодките отново излязоха една след друга. През 1908 година те бяха 46, по-късно останаха само 7 и никой не знаеше кой ги е вързал там. Ключът е у госпожа Щерева, питайте на номер 19. Брат ѝ поправя стълбите и бере ябълки. Входът струва 12,50 лева на ден.'),
    'sr': (LATIN, 'Фењер је висио крај реке до јутра, а онда су чамци поново испловили један за другим. Године 1908. било их је 46, касније је остало само 7 и нико није знао ко их је тамо везао. Кључ је код госпође Ђурић, питајте на броју 19. Њен брат поправља мердевине и бере шљиве. Улаз стаје 12,50 динара на дан.'),
    'ko': (KOREAN, '등불은 아침이 올 때까지 강가에 걸려 있었고, 배들은 하나씩 다시 떠났다. 1908년에는 46척이 있었지만 나중에는 7척만 남았고, 누가 거기에 묶어 두었는지 아무도 몰랐다. 열쇠는 윤 씨 부인이 가지고 있으니 19번지에 물어보십시오. 부인의 동생은 사다리를 고치고 과수원에서 배를 딴다. 입장료는 하루에 1,250원이며 어린이는 무료입니다.'),
    'ja': (JAPANESE, '灯籠は朝が来るまで川のそばに掛かっていて、舟は一艘ずつまた出ていった。1908年には46艘あったが、のちに7艘だけが残り、だれがそこにつないだのか知る人はいなかった。鍵は桜井さんが預かっているので、19番地でたずねてください。弟さんははしごを直し、リンゴを摘んでいます。入場料は1日1,250円、こどもは無料です。'),
    'zh': (CHINESE, '灯笼一直挂在河边，直到早晨来临，船只又一艘接一艘地出发了。1908年这里有46艘船，后来只剩下7艘，没有人知道是谁把它们拴在那里的。钥匙由秦太太保管，请到19号询问。她的弟弟修理梯子，也在果园里摘梨。门票每天12.50元，儿童免费。参观的人可以在门边的本子上写下自己的名字。'),
    'zh-Hant': (TAIWAN, '燈籠一直掛在河邊，直到早晨來臨，船隻又一艘接一艘地出發了。1908年這裡有46艘船，後來只剩下7艘，沒有人知道是誰把它們拴在那裡的。鑰匙由秦太太保管，請到19號詢問。她的弟弟修理梯子，也在果園裡摘梨。門票每天12.50元，兒童免費。參觀的人可以在門邊的本子上寫下自己的名字。'),
}
W, H, EDGE = 595, 842, 60
WIDE = {'ja', 'zh', 'zh-Hant'}


def broken(text, font, size, wide):
    """The text in lines that fit between the edges."""
    out, line = [], ''
    for part in (list(text) if wide else [w + ' ' for w in text.split()]):
        if line and font.text_length((line + part).rstrip(), size) > W - 2 * EDGE and part not in '，。、；？！）':
            out.append(line.rstrip())
            line = ''
        line += part
    return out + [line.rstrip()]


def page(name, size):
    """The page as it was printed, and its lines."""
    fonts, text = TEXTS[name]
    doc = fitz.open()
    p, y, lines = doc.new_page(width=W, height=H), EDGE + size, []
    # Paragraphs in turn from both fonts, until the page is full.
    while True:
        for k, f in enumerate(fonts):
            file = str(FONTS / f)
            font = fitz.Font(fontfile=file)
            missing = {c for c in text if c != ' ' and not font.has_glyph(ord(c))}
            assert not missing, (name, f, missing)
            for line in broken(text, font, size, name in WIDE):
                if y > H - EDGE:
                    return doc, lines
                p.insert_text((EDGE, y), line, fontsize=size, fontfile=file, fontname=f'F{k}')
                lines.append(line)
                y += size * 1.5
            y += size


def scan(doc, poor, seed):
    dpi, askew, ink, grain, quality = (110, 1.0, 70, 14.0, 45) if poor else (200, 0.0, 25, 4.0, 85)
    pix = doc[0].get_pixmap(dpi=dpi * 2, colorspace=fitz.csGRAY)
    image = Image.frombytes('L', (pix.width, pix.height), pix.samples).rotate(askew, Image.Resampling.BICUBIC, fillcolor=255)
    image = image.resize((pix.width // 2, pix.height // 2), Image.Resampling.BOX).filter(ImageFilter.GaussianBlur(0.6 if poor else 0.4))
    dots = numpy.asarray(image, dtype=numpy.float32) / 255 * (238 - ink) + ink
    dots += numpy.random.default_rng(seed).normal(0, grain, dots.shape)
    out = io.BytesIO()
    Image.fromarray(dots.clip(0, 255).astype(numpy.uint8)).save(out, 'JPEG', quality=quality)
    return out.getvalue()


def main(out, sizes='11'):
    out = pathlib.Path(out)
    out.mkdir(parents=True, exist_ok=True)
    for seed, name in enumerate(TEXTS):
        for size in map(float, sizes.split(',')):
            doc, lines = page(name, size)
            for poor in (False, True):
                file = out / f'{name} {size:g} {"poor" if poor else "good"}'
                pdf = fitz.open()
                pdf.new_page(width=W, height=H).insert_image(fitz.Rect(0, 0, W, H), stream=scan(doc, poor, seed))
                pdf.save(f'{file}.pdf', no_new_id=True)
                pathlib.Path(f'{file}.txt').write_text('\n'.join(lines) + '\n', 'utf-8', newline='\n')
    print(len(list(out.glob('*.pdf'))), 'scans')


main(*sys.argv[1:])
