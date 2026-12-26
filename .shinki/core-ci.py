"""Build the single IG library. CoreKit owns closure resolution and staging."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def redist():
    if path := os.environ.get('VCToolsRedistDir'):
        return Path(path)
    finder = Path(os.environ['ProgramFiles(x86)']) / 'Microsoft Visual Studio/Installer/vswhere.exe'
    install = subprocess.check_output([
        finder, '-latest', '-products', '*', '-requires',
        'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-property', 'installationPath',
    ], text=True).strip()
    versions = Path(install) / 'VC/Redist/MSVC'
    return max((p for p in versions.iterdir() if (p / 'x64').is_dir() and all(
        part.isdigit() for part in p.name.split('.'))), key=lambda p: tuple(map(int, p.name.split('.'))))


def corekit_fonts(target):
    # Use the exact SDK checkout resolved by Cargo.lock, including outside CI.
    metadata = json.loads(subprocess.check_output([
        'cargo', 'metadata', '--locked', '--format-version', '1', '--filter-platform', target,
    ], cwd=ROOT))
    sdk, = [p for p in metadata['packages'] if p['name'] == 'shinki-emu-sdk']
    fonts = Path(sdk['manifest_path']).parents[3] / 'Assets' / 'Fonts'
    for locale, expected in (
        ('JP', 'c2f3b4d463500a2ddcd3849cded1fceeb9fd6d1c32e6cbecd568453ba50fc68f'),
        ('SC', 'a3041811a78c361b1de50f953c805e0244951c21c5bd412f7232ef0d899af0da'),
    ):
        font = fonts / f'NotoSans{locale}-Variable.ttf'
        if hashlib.sha256(font.read_bytes()).hexdigest() != expected:
            raise ValueError(f'Unreviewed CoreKit font: {font.name}')
        license_text = (fonts / f'OFL-NotoSans{locale}.txt').read_text(encoding='utf-8')
        if license_text != (ROOT / '.shinki/OFL-NotoSans.txt').read_text(encoding='utf-8'):
            raise ValueError(f'Unreviewed CoreKit font license: {font.name}')
    return fonts


def web_environment():
    return {"IG_COREKIT_FONTS": str(corekit_fonts("wasm32-unknown-emscripten"))}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--target', required=True)
    parser.add_argument('--mode', required=True, choices=['standalone', 'signed-input'])
    parser.add_argument('--out', required=True, type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    if args.target == 'x86_64-pc-windows-msvc':
        env['VCToolsRedistDir'] = str(redist())
    else:
        env['IG_COREKIT_FONTS'] = str(corekit_fonts(args.target))
    if args.target == 'x86_64-pc-windows-msvc' and (path := env.get('GITHUB_ENV')):
        with open(path, 'a', encoding='utf-8') as output:
            print('VCToolsRedistDir=' + env['VCToolsRedistDir'], file=output)
    flags = ['--locked', '--target', args.target]
    host = subprocess.check_output(['rustc', '-vV'], cwd=ROOT, text=True).splitlines()
    if 'host: ' + args.target in host:
        subprocess.run(['cargo', 'test', *flags, '--workspace', '--lib', '--tests'], cwd=ROOT, env=env, check=True)
    with (args.out / 'cargo.jsonl').open('wb') as log:
        subprocess.run(['cargo', 'build', *flags, '--release', '--lib', '-p', 'ig-engine',
                        '--message-format=json'], cwd=ROOT, env=env, stdout=log, check=True)


if __name__ == '__main__':
    main()
