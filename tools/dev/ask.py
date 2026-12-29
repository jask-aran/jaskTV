# ask.get(path, body=None): the running Windows app's core, with its secret (never printed).
import json,re,urllib.request,urllib.error
from here import DATA
L=DATA+'/jasktv.log'; C=DATA+'/core'
def make(log,core):
    port=re.findall(r'listening on 127\.0\.0\.1:(\d+)',open(log,errors='replace').read())[-1]
    s=json.load(open(core+'/jasktv-core-state.json'))['access_secret']
    def get(path,body=None,wait=40):
        q=urllib.request.Request(f'http://127.0.0.1:{port}{path}',data=None if body is None else json.dumps(body).encode(),headers={'Authorization':'Bearer '+s})
        try: return json.load(urllib.request.urlopen(q,timeout=wait))
        except urllib.error.HTTPError as e: return e.code
    return get
get=make(L,C)
