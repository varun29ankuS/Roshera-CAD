import json,glob,sys
which=sys.argv[1]; rows=sys.argv[2].split(','); w=int(sys.argv[3]) if len(sys.argv)>3 else 500; only=sys.argv[4:] 
sys.stdout.reconfigure(encoding='utf-8')
for f in sorted(glob.glob('runs/scores/*.%s.json'%which)):
    r=json.load(open(f,encoding='utf8'))
    if only and r['id'] not in only and not any(x in f for x in only): continue
    o=[]
    for k in rows:
        v=r['rows'][k]
        if v['status']=='fail' or (v['status']=='not measured' and k in('G2','G4')): o.append('  %s %s %s: %s'%(k,v['status'][:4],v['score'],' | '.join(v['findings'])[:w]))
        for q in ('unresolved','rounded'):
            if v.get(q): o.append('    %s: %s'%(q,' | '.join(v[q])[:w]))
    if o: print(r['id']);print('\n'.join(o))
