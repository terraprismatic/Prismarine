"""Render docs/ui-roadmap.md as a portable HTML page. No third-party packages."""
from html import escape
from pathlib import Path
import re

DOCS = Path(__file__).resolve().parents[1] / 'docs'


def inline(text):
    text = escape(text.replace('\n', ' ').strip())
    text = re.sub(r'\*\*(.+?)\*\*', r'<strong>\1</strong>', text)
    return re.sub(r'`([^`]+)`', r'<code>\1</code>', text)


def prose(text):
    blocks = []
    for block in text.strip().split('\n\n'):
        if block.startswith('- '):
            items = ''.join(f'<li>{inline(item)}</li>' for item in re.split(r'\n- ', block[2:]))
            blocks.append(f'<ul>{items}</ul>')
        else:
            blocks.append(f'<p>{inline(block)}</p>')
    return ''.join(blocks)


def stages(text):
    cards = []
    for section in text.split('\n### ')[1:]:
        title, body = section.split('\n', 1)
        label, heading = title.split(' — ')
        tasks, _, goal = body.partition('**Done when:**')
        items = re.findall(r'^- \[([ xX])\] (.*?)(?=^- |\Z)', tasks, re.M | re.S)
        checks = ''.join(f'<li class="{"done" if mark.strip() else "todo"}">{inline(task)}</li>'
                         for mark, task in items)
        complete = sum(bool(mark.strip()) for mark, _ in items)
        current = heading.endswith(' (next)')
        if current:
            heading = heading.removesuffix(' (next)')
        status = 'Next up' if current else 'Planned'
        if label == 'Launcher work':
            label, heading, status = 'Launcher', 'Installation, updates and sign-in', 'Parallel'
        if complete == len(items):
            status = 'Complete'
        elif complete:
            status = 'In progress'
        finish = f'<p class="goal"><b>Done when</b> {inline(goal)}</p>' if goal else ''
        cards.append(f'''<details class="stage" {'open' if current else ''}>
<summary><span class="meta">{escape(label)} <em>{status}</em></span>
<span class="name">{escape(heading)}</span><small>{complete} / {len(items)} verified</small></summary>
<ul class="checks">{checks}</ul>{finish}</details>''')
    return '\n'.join(cards)


def render(source):
    intro, experience, work, later, decisions = re.split(r'^## .+\n', source, flags=re.M)
    goal, baseline = intro.split('\n\n')[2:4]
    tree, notes = experience.split('```')[1:]
    lines = tree.removeprefix('text\n').strip().splitlines()
    menu = ''.join(f'<div style="--level:{(len(line)-len(line.lstrip()))//2}">{inline(line)}</div>'
                   for line in lines)
    future = []
    for block in later.split('\n### ')[1:]:
        title, body = block.split('\n', 1)
        future.append(f'<details><summary>{escape(title)}</summary>{prose(body)}</details>')
    questions = []
    for row in decisions.splitlines():
        if row.startswith('| ') and not row.startswith('| Question '):
            question, recommendation, when = row.strip('|').split('|')
            questions.append(f'<details><summary><span class="meta">{inline(when)}</span>'
                             f'{inline(question)}</summary><p>{inline(recommendation)}</p></details>')
    return PAGE.format(css=STYLE, goal=inline(goal.removeprefix('**Goal:**')), baseline=inline(baseline),
                       menu=menu, notes=prose(notes), stages=stages(work), future='\n'.join(future),
                       decisions='\n'.join(questions), count=len(questions))


STYLE = '''
:root{color-scheme:dark;--ink:#eaf4ff;--muted:#a9bfd1;--line:#2a4056;--a:#68f3d6;--panel:#101e30}
*{box-sizing:border-box}html{scroll-padding-top:90px}body{margin:0;background:#091321;color:var(--ink);font:16px/1.6 system-ui,sans-serif}
main,nav,header{width:min(1100px,91%);margin:auto}header{position:relative;padding:64px 0 48px;isolation:isolate}
header svg{position:absolute;right:0;top:0;width:46%;height:100%;z-index:-1}header p{max-width:56%;margin-bottom:0}
h1,h2,.name,summary{line-height:1.18;letter-spacing:-.025em}h1{font-size:clamp(34px,5.1vw,62px);margin:20px 0;letter-spacing:-.055em}
h2{font-size:clamp(26px,3vw,36px);margin:0 0 20px}p,li{color:var(--muted)}strong,code{color:var(--ink)}
.meta,small,em,header b{font:600 12px/1.5 ui-monospace,Consolas,monospace;letter-spacing:.09em;text-transform:uppercase;color:var(--a)}
header b{letter-spacing:.19em}nav,.row{display:flex;align-items:center;gap:24px;flex-wrap:wrap}aside{position:sticky;top:0;background:#091321f5;z-index:2;border-block:1px solid var(--line)}
nav{padding:15px 0;font-size:14px;font-weight:600}a{color:var(--muted);text-decoration:none}a:hover,summary:hover,button:hover{color:var(--a)}
nav a:last-child{margin-left:auto}button{cursor:pointer;font:inherit;font-size:14px;background:none;color:var(--ink);border:1px solid var(--line);border-radius:8px;padding:6px 12px}
section{margin:52px 0}.row{justify-content:space-between;margin-bottom:22px}.row h2{margin:0}
details,.tree{background:var(--panel);border:1px solid var(--line);border-radius:14px;margin:10px 0;overflow:hidden}
details[open]{border-color:#3b6576}summary{cursor:pointer;position:relative;list-style:none;padding:22px 54px 22px 24px;font-size:19px;font-weight:600}
summary::-webkit-details-marker{display:none}summary:after{content:'+';position:absolute;right:22px;top:calc(50% - 14px);color:var(--a);font:22px monospace}details[open]>summary:after{content:'−'}
.meta{display:block;margin-bottom:8px}em{margin-left:10px;padding:3px 8px;background:#1c3646;border-radius:5px;font-size:11px;color:var(--muted)}
small{color:var(--muted);letter-spacing:0;text-transform:none;float:right;margin:5px 8px 0 0}.name{font-size:22px}
.timeline{padding-left:34px;border-left:1px solid #36566e;margin-left:8px}.stage{position:relative;overflow:visible;margin:16px 0}
.stage:before{content:'';position:absolute;top:29px;left:-42px;width:12px;height:12px;background:#091321;border:2px solid #597c96;border-radius:50%}
.stage[open]:before{background:var(--a);border-color:var(--a);box-shadow:0 0 16px #68f3d680}.stage[open] em{color:var(--a)}
ul{padding:0 25px 0 43px;margin:0}li{margin:0 0 14px;padding-left:4px}li::marker{color:var(--a)}.checks{list-style:none;padding-left:52px}
.checks li:before{content:'□';position:absolute;margin-left:-30px;color:var(--a);font:21px/1.2 monospace}.checks .done:before{content:'✓'}
details p{margin:0 24px 22px}.goal{border-top:1px solid var(--line);padding-top:16px}.goal b{color:var(--a);margin-right:6px}
.split{display:grid;grid-template-columns:1fr 1fr;align-items:start;gap:26px}.tree{padding:18px;font-size:15px;margin:0}
.tree div{margin:5px 0 5px calc(var(--level)*15px);border-left:2px solid #6584b6;background:#172a41;padding:7px 10px;border-radius:0 6px 6px 0;white-space:pre-wrap}
.tree div:nth-child(2){color:var(--a);border-color:var(--a)}.tree div:last-child{color:var(--muted)}.notes p{margin-top:0}.notes ul{padding:0 0 0 18px}
#decisions .meta{color:#f4c487}footer{padding:20px 0 44px;border-top:1px solid var(--line);font-size:14px;color:var(--muted)}
@media(max-width:760px){header{padding:32px 0}header svg{width:58%;opacity:.23}header p{max-width:none}nav{gap:12px;font-size:13px}nav a:last-child{display:none}.split{display:block}.tree{margin-bottom:20px}.row{gap:12px}.timeline{padding-left:19px}.stage:before{left:-27px}small{float:none;display:block}.name{font-size:19px}summary{padding:18px 40px 18px 16px}section{margin:34px 0}aside{position:static}}
@media print{aside,button,header svg{display:none}body{background:white;--panel:white;--ink:black;--muted:#333;--a:#075f56;--line:#ccc}details{break-inside:avoid}.tree div,em{background:white}#decisions .meta{color:#743e00}}
'''

PAGE = '''<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Prismarine • Menu &amp; matchmaking roadmap</title>
<!-- Generated by scripts/render-roadmap.py from docs/ui-roadmap.md. -->
<style>{css}</style></head><body>
<header><b>Prismarine &nbsp; / &nbsp; TH19</b><h1>Menu &amp; matchmaking<br>roadmap</h1><p>{goal}</p>
<svg viewBox="0 0 480 380" aria-hidden="true">
<defs><radialGradient id="halo"><stop stop-color="#186d83"/><stop offset="1" stop-color="#091321"/></radialGradient></defs>
<circle cx="255" cy="190" r="185" fill="url(#halo)"/>
<g fill="none" stroke="#355970"><circle cx="255" cy="190" r="156"/><circle cx="255" cy="190" r="130" stroke-dasharray="1 8"/><path d="M255 14V366M65 190H450"/></g>
<path d="M18 242L175 190L296 190" stroke="#c9fff9" stroke-width="2" fill="none"/>
<path d="M255 66L126 273L360 240Z" fill="#4adbc233" stroke="#a2fff1" stroke-width="2"/>
<path d="M255 66L239 218L126 273Z" fill="#70e6e955"/><path d="M126 273L239 218L360 240Z" fill="#8677f599"/>
<path d="M255 66L239 218L360 240Z" stroke="#a2fff1" fill="#619bf542"/>
<path d="M296 190L474 99L474 140Z" fill="#66f5d9"/><path d="M296 190L474 154L474 196Z" fill="#75caff"/><path d="M296 190L474 210L474 250Z" fill="#a99aff"/>
<g fill="#b9fff6"><circle cx="255" cy="34" r="4"/><circle cx="99" cy="190" r="4"/><circle cx="255" cy="346" r="4"/></g></svg></header>
<aside><nav><a href="#plan">Milestones</a><a href="#menu">Menu</a><a href="#later">Later</a><a href="#decisions">Decisions ({count})</a><a href="ui-roadmap.md">Markdown ↗</a></nav></aside>
<main><section id="plan"><div class="row"><h2>Implementation order</h2><button type="button" id="toggle">Expand all</button></div>
<div class="timeline">{stages}</div><p>{baseline}</p></section>
<section id="menu"><h2>Player experience</h2><div class="split"><div class="tree">{menu}</div><div class="notes">{notes}</div></div></section>
<section id="later"><h2>Later features</h2><p>Design for these now. They don’t block casual play.</p>{future}</section>
<section id="decisions"><h2>Open decisions</h2><p>Expand a question to see the working recommendation. The label shows when to revisit it.</p>{decisions}</section>
<footer>Prismarine &nbsp; / &nbsp; Design plan, not a list of shipped features.</footer></main>
<script>
const cards = [...document.querySelectorAll('details')];
const button = document.getElementById('toggle');
function update() {{ button.textContent = cards.every(card => card.open) ? 'Collapse all' : 'Expand all'; }}
button.onclick = () => {{ const open = cards.some(card => !card.open); cards.forEach(card => card.open = open); }};
cards.forEach(card => card.addEventListener('toggle', update));
let closed = [];
window.onbeforeprint = () => {{ closed = cards.filter(card => !card.open); closed.forEach(card => card.open = true); }};
window.onafterprint = () => closed.forEach(card => card.open = false);
</script></body></html>
'''

if __name__ == '__main__':
    source = (DOCS / 'ui-roadmap.md').read_text(encoding='utf-8')
    (DOCS / 'ui-roadmap.html').write_text(render(source), encoding='utf-8', newline='\n')
