"""Generate the file-backed title graphics catalogue from the pinned runtime.
Run from the repository root after changing the larp pin. No game data used.
"""
from pathlib import Path
import re, json
root = Path(__file__).resolve().parents[3]
source = root / 'vendor/larp/crates/larp-game/src/settings.rs'
text = source.read_text(encoding='utf-8')
values = (source.parent / 'settings_values.rs').read_text(encoding='utf-8')
pair_pattern = r'c\("([^"\\]*)",\s*(-?[\d.]+)\)'
constants = {name: re.findall(pair_pattern, body) for name, body in re.findall(r'(?:pub )?const (\w+): &\[Choice\] = &\[(.*?)\];', text+'\n'+values, re.S)}
body = text.split('pub const SETTINGS: &[Setting] = &[',1)[1].split('\n];',1)[0]
entries = []
def choices(expr):
    if expr.startswith('&['): return re.findall(pair_pattern,expr)
    if expr not in constants: raise ValueError('Unresolved choices: '+expr)
    return constants[expr]
def add(key,label,about,expr):
    options=choices(expr)
    if not options: raise ValueError('No choices for '+key)
    group = 'Lighting & shadows' if any(x in key for x in ['shadow','illumination','lighting','scatter']) else 'Textures & detail' if any(x in key for x in ['texture','lod','distance','cull','people','grass']) else 'Ray tracing' if key.startswith(('rt_','bvh_')) else 'Effects & quality'
    entries.append((key,label,about,group,options))
for match in re.finditer(r'(?:untested|picture)\("([^"]+)", "([^"]+)", "([^"]+)", 0x[0-9a-fA-F]+, Kind::\w+, (.*?), When::[^\n]+\),', body):
    add(*match.groups())
for block in re.findall(r'Setting \{(.*?)\n    \},',body,re.S):
    if not re.search(r'env:\s*None',block):continue
    fields=[re.search(rf'{f}: "([^"\\]*)"',block) for f in ['key','label','about']]
    expr=re.search(r'choices:\s*(&\[.*?\]|\w+)\s*,\s*\n\s*when:',block,re.S)
    if not all(fields) or expr is None:raise ValueError('Unparsed title setting: '+block[:80])
    add(*(m[1] for m in fields),expr[1])
assert len({e[0] for e in entries})==len(entries)
q=lambda s:json.dumps(s,ensure_ascii=False)
out=['using System;','using System.Linq;','','// Generated from larp-game/src/settings.rs and settings_values.rs.', '// These keys are file-backed title settings, not invented LARP variables.', 'internal static class TitleSettingsCatalog {','    internal sealed class Entry { internal string Key,Label,Description,Group; internal string[] Options; internal double[] Numbers; }','    internal static readonly Entry[] Entries={']
for key,label,about,group,options in entries:
    about=about.replace("The title's", "The game's").replace("the title's", "the game's").replace("the title", "the game")
    if key == 'ray_reconstruction':
        about = 'Uses NVIDIA DLSS to reduce noise in ray-traced lighting. Requires a compatible NVIDIA RTX graphics card and DLSS upscaling. If unavailable, your selected upscaler is used without Ray Reconstruction.'
    elif key == 'draw_scale':
        about = "Adjusts how far away objects and grass remain visible. Lower values hide distant detail sooner; higher values keep it visible farther away. Individual object and grass distance settings take priority when you change them separately. Game default leaves the game's distances unchanged."
    out.append('        new Entry {Key='+q('title:'+key)+',Label='+q(label)+',Description='+q(about+' Changes apply the next time you play. You can also adjust this in F10.')+',Group='+q(group)+',Options=new[]{'+','.join(q(x) for x in ['Keep in-game setting|','Game default|default']+[v+'|'+v for v,n in options])+'},Numbers=new double[]{'+','.join(n for v,n in options)+'}},')
out+=['    };','    internal static string FileKey(string runtimeKey) { switch(runtimeKey) {']
for block in re.findall(r'Setting \{(.*?)\n    \},',body,re.S):
    env=re.search(r'env:\s*Some\("([^"]+)"\)',block)
    key=re.search(r'key:\s*"([^"]+)"',block)
    if env and key:out.append('        case '+q(env[1])+': return '+q(key[1])+';')
out+=['        default: return null;','    }}','    internal static void Validate() {','        if(Entries.Select(e=>e.Key).Distinct().Count()!=Entries.Length || Entries.Any(e=>e.Options.Length<3 || e.Numbers.Length!=e.Options.Length-2))throw new Exception("Invalid title settings catalogue.");','    }','}']
Path(__file__).with_name('TitleSettingsCatalog.cs').write_text('\n'.join(out)+'\n',encoding='utf-8')
print('Generated',len(entries),'file-backed title graphics settings')
