"""Verify that the pinned upstream and recorded layers reproduce vendor/larp."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]


def verify(revision, recipe_path):
    spec = json.loads(recipe_path.read_text(encoding='utf-8'))
    if not spec['layers']:
        raise ValueError('reconstruction recipe has no layers')
    with tempfile.TemporaryDirectory(prefix='nd-larp-index-') as temp:
        env = dict(os.environ, GIT_INDEX_FILE=str(Path(temp) / 'index'))

        def git(*args):
            return subprocess.check_output(
                ['git', '-C', str(REPO), *args], env=env, text=True,
                stdin=subprocess.DEVNULL,
            ).strip()

        def expect(label, found, expected):
            if found != expected:
                raise ValueError(f'{label}: expected {expected}, reconstructed {found}')
            print(f'{label}: {found}', flush=True)

        pin = spec['upstream']
        expect('Pinned upstream tree', git('rev-parse', f'{pin}^{{tree}}'), spec['upstream_tree'])
        git('read-tree', pin)
        for layer in spec['layers']:
            patch = recipe_path.parent / layer['patch']
            git('apply', '--cached', '--whitespace=nowarn', str(patch))
            expect(patch.name, git('write-tree'), layer['tree'])
        expect(f'{revision}:vendor/larp', git('write-tree'), git('rev-parse', f'{revision}:vendor/larp'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--revision', default='HEAD')
    parser.add_argument('--recipe', type=Path, default=HERE / 'recipe.json')
    args = parser.parse_args()
    try:
        verify(args.revision, args.recipe.resolve())
    except (KeyError, ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, f'Reconstruction failed: {error}\n')


if __name__ == '__main__':
    main()
