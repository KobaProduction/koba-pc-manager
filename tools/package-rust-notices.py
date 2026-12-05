"""Collect dependency notices for the Cargo target distributed in a package."""

import json
from pathlib import Path
import re
import sys


def linked_packages(metadata):
    packages = {package['id']: package for package in metadata['packages']}
    dependencies = {node['id']: node['deps'] for node in metadata['resolve']['nodes']}
    pending = list(metadata['workspace_members'])
    visited = set()
    while pending:
        identity = pending.pop()
        if identity in visited:
            continue
        visited.add(identity)
        package = packages[identity]
        if package['source']:
            yield package
        pending.extend(
            dep['pkg'] for dep in dependencies[identity]
            if any(kind['kind'] is None for kind in dep['dep_kinds'])
        )


def notices(package):
    root = Path(package['manifest_path']).parent
    pattern = re.compile(r'^(license|copying|notice|copyright|ofl|ufl)(?:$|[-_.])', re.I)
    files = {
        path for directory in (root, *root.glob('**/fonts'), *root.glob('**/licenses'))
        if directory.is_dir()
        for path in directory.iterdir() if path.is_file() and pattern.match(path.name)
    }
    if license_file := package['license_file']:
        files.add(root / license_file)
    for path in sorted(files):
        yield path.relative_to(root), path.read_text(encoding='utf-8', errors='replace').strip()


def write_notices(metadata, output):
    output.write('Koba PC Manager third-party notices\n')
    for package in sorted(linked_packages(metadata), key=lambda item: (item['name'], item['version'])):
        output.write(f"\n{'=' * 70}\n{package['name']} {package['version']}\n")
        output.write(f"SPDX: {package['license'] or 'See the license file'}\n")
        if package['repository']:
            output.write(package['repository'] + '\n')
        for name, content in notices(package):
            output.write(f'\n{name.as_posix()}\n\n{content}\n')


if __name__ == '__main__':
    with Path(sys.argv[1]).open(encoding='utf-8-sig') as source:
        metadata = json.load(source)
    with Path(sys.argv[2]).open('w', encoding='utf-8', newline='\n') as output:
        write_notices(metadata, output)
