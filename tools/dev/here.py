# here.py: this computer's folders, as tools/dev/env.sh has them.
import pathlib,re
ROOT=pathlib.Path(__file__).resolve().parents[2]
_f=ROOT/'.local/machine.env'; _e=dict(re.findall(r'^(\w+)=(\S*)',_f.read_text(),re.M)) if _f.exists() else {}
WINUSER=_e.get('WINUSER','/mnt/c/Users/jaska'); WIN=_e.get('WIN',WINUSER+'/jaskTV-build'); DATA=WINUSER+'/AppData/Roaming/jaskTV'
