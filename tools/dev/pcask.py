# pcask.py: what the test copy's core says of the other devices and of who is in the way (its log is lib.err)
import ask,json; from here import WIN
get=ask.make(WIN+'/lib.err',ask.C)
for d in get('/api/devices'):
    p=d.get('presence') or {}; print(d['name'],'near' if d.get('near') else 'away',{k:p.get(k) for k in ('title','detail','playing','who','mine','art','positionMs')})
print([(l['allowed'],l['streams'],l['verdict'],[(o['name'],o['kind'],o['title'],(o.get('who') or {}).get('name')) for o in l['ours']]) for l in get('/api/logins')['logins']])
