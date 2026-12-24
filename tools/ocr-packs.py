"""Makes the packs of reading models that Shorui downloads: python tools/ocr-packs.py <models> <Apache licence text> <out>

<models> has a folder for each repository of huggingface.co/PaddlePaddle with its inference.onnx and inference.yml. The
same files always give the same packs, byte for byte with the same Python. At the end it prints the lines for src/neural.rs and
src/cache_guard.rs. Uploads nothing.
"""
import hashlib, pathlib, sys, zipfile

import yaml

# Pack: its files, each from which repository, and what the repository's file has to be.
KNOWN = {
    'korean_PP-OCRv5_mobile_rec_onnx': '92f0b7785e64fc9090106a241cf4c1eb97472824558272751b88a2a4476d3a08',
    'cyrillic_PP-OCRv5_mobile_rec_onnx': '5371ee1ddaa7983cc62d0818d99e982b6804638c85e4f960d59a574094e172e5',
    'PP-OCRv5_server_det_onnx': '10803475a591f7dc623e24670fb5752ec94d39a1f8cf069aac1b6f0ce19cfc85',
    'PP-OCRv5_server_rec_onnx': 'd9dc333c9c7b042c6dffb8e33d72b6f65c9c1d463d0a3c2f78174fea55e94752',
}
PACKS = {
    'korean': {'rec': 'korean_PP-OCRv5_mobile_rec_onnx'},
    'cyrillic': {'rec': 'cyrillic_PP-OCRv5_mobile_rec_onnx'},
    'large': {'det': 'PP-OCRv5_server_det_onnx', 'rec': 'PP-OCRv5_server_rec_onnx'},
}
NOTICE = '''The models in this pack are PaddleOCR's PP-OCRv5 models ({names}),
published by the PaddlePaddle authors as ONNX files under the Apache License 2.0
(LICENSE-{key}.txt) at https://huggingface.co/PaddlePaddle. The model files are unchanged.
rec-{key}.txt is the list of letters from the inference.yml beside the model.
'''


def letters(path):
    # As plain text: YAML would take some of them for numbers, dates or yes and no.
    all = yaml.load(path.read_text('utf-8'), yaml.BaseLoader)['PostProcess']['character_dict']
    assert all and not any('\n' in c or '\r' in c or not c for c in all), path
    return '\n'.join(all).encode()


def main(models, licence, out):
    models, out = pathlib.Path(models), pathlib.Path(out)
    licence = pathlib.Path(licence).read_bytes().replace(b'\r\n', b'\n')
    assert b'Version 2.0, January 2004' in licence and b'END OF TERMS AND CONDITIONS' in licence
    out.mkdir(parents=True, exist_ok=True)
    sums, code = [], []
    for key, parts in PACKS.items():
        files = {f'LICENSE-{key}.txt': licence, f'MODELS-{key}.txt': NOTICE.format(key=key, names=', '.join(parts.values())).encode()}
        for part, name in parts.items():
            files[f'{part}-{key}.onnx'] = data = (models / name / 'inference.onnx').read_bytes()
            assert hashlib.sha256(data).hexdigest() == KNOWN[name], f'{name} is another file'
        files[f'rec-{key}.txt'] = letters(models / parts['rec'] / 'inference.yml')
        pack = out / f'shorui-ocr-{key}-1.zip'
        with zipfile.ZipFile(pack, 'w', zipfile.ZIP_DEFLATED, compresslevel=9) as z:
            for name in sorted(files):
                info = zipfile.ZipInfo(name, (2026, 12, 23, 0, 0, 0))
                info.compress_type, info.create_system, info.external_attr = zipfile.ZIP_DEFLATED, 0, 0
                z.writestr(info, files[name])
        data = pack.read_bytes()
        whole = hashlib.sha256(data).hexdigest()
        sums.append(f'{whole}  {len(data):>10}  {pack.name}')
        code.append(f'pub const {key.upper()}: Pack = Pack {{\n    file: "{pack.name}",\n    sha256: "{whole}",\n    bytes: {len(data)},\n}};')
        code += [f'    (\n        "{pack.name}",\n        "{n}",\n        {len(files[n])},\n        "{hashlib.sha256(files[n]).hexdigest()}",\n    ),' for n in sorted(files)]
        code.append(f'    (\n        "{pack.name}.ok",\n        "{whole}",\n    ),')
    (out / 'SHA256SUMS.txt').write_text('\n'.join(sums) + '\n', newline='\n')
    print('\n'.join(code))


main(*sys.argv[1:])
