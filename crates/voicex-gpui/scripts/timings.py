"""Summarize callbacks only. All times are ms and use the nearest-rank quantile."""
from collections import defaultdict
from pathlib import Path
import json
import math
import sys

def summary(values):
    if not values:
        return 'n/a'
    s = sorted(values)
    return '/'.join(f'{s[math.ceil(len(s)*q)-1]:.2f}' for q in (.5,.95,.99,1))

def intervals(timestamps):
    return [b-a for a,b in zip(timestamps, timestamps[1:])]

def live_timeline(r):
    def elapsed(name, origin='start'):
        if not r[name] or not r[origin]:
            return '-'
        if r[name][0][0] < r[origin][0][0]:
            return 'before-request'
        return f'{r[name][0][0]-r[origin][0][0]:.2f}'

    stats = ' '.join(r['stop'][0][1]) if r['stop'] else 'no stop stats'
    print(' ',r['start'][0][1][0], 'target',elapsed('target'),
          'ui',elapsed('ui_submit'), 'render',elapsed('render'),
          'paint',elapsed('paint'), 'pcm',elapsed('first_pcm'),
          'stop->drop',elapsed('stream_dropped','stop_request'),
          'errors',len(r['audio_error']),stats)

def native(path,limit):
    runs = defaultdict(lambda: defaultdict(list))
    for line in path.read_text().splitlines():
        t, epoch, label = line.split('\t', 2)
        name, *args = label.split()
        runs[epoch][name].append((int(t)/1000, args))
    for style in ('Classic','Enhanced'):
        sessions = [r for r in runs.values() if r['start'] and r['start'][0][1][-1]==style]
        if not sessions:
            continue
        first, submit, gaps, pcm, stop = [], [], [], [], []
        different, active, hidden,shown = 0,0,0,0
        for r in sessions:
            start=r['start'][0][0]
            if r['ui_submit']:
                submit.append(r['ui_submit'][0][0]-start)
            if r['paint']:
                first.append(r['paint'][0][0]-start)
            if r['first_pcm']:
                pcm.append(r['first_pcm'][0][0]-start)
            if (r['first_pcm'] and not r['audio_error'] and r['stream_dropped']
                    and r['stop_request'] and r['stream_dropped'][0][0] >= r['stop_request'][0][0]):
                stop.append(r['stream_dropped'][0][0]-r['stop_request'][0][0])
            gaps.extend(intervals([t for t,_ in r['paint'] if 0<=t-start<30000]))
            different+=sum('focus_same=false' in a for _,a in r['shown'])
            active+=sum('active=true' in a for _,a in r['shown'])
            hidden+=sum('visible=false' in a for _,a in r['hidden'])
            shown+=sum('visible=true' in a for _,a in r['shown'])
        print(path.stem,style,'sessions/shown/paint/hidden',len(sessions),shown,len(first),hidden,
              'changed/active',different,active,'submit',summary(submit),'first',summary(first),
              'intervals',len(gaps),summary(gaps),'long',sum(g>limit for g in gaps),
              'pcm',summary(pcm),'stop->drop',summary(stop))
        for r in sessions:
            if r['start'][0][1][0] != 'replay':
                live_timeline(r)
for folder in sys.argv[1:]:
    print(Path(folder).name,'p50/p95/p99/max in ms')
    web=json.loads((Path(folder)/'web.json').read_text())
    limit=1500/(32 if Path(folder).name=='windows' else 60)
    f=web['frames']
    g=intervals([t for t,*_ in f if t<30000])
    print('Web RAF first sampled opacity >.005',next((v[0] for v in f if v[1]>.005),None),
          'intervals',len(g),summary(g),'long',sum(v>limit for v in g),'last',f[-1])
    for p in sorted(Path(folder).glob('*.tsv')):
        native(p,limit)
