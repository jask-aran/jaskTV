# sheet.py <out> <columns' height> <name>...: puts photographs (shots/lib) side by side
import sys; from PIL import Image; from here import WIN
D=WIN+'/shots/lib/'; H=int(sys.argv[2]); a=[Image.open(D+n+'.png').convert('RGB') for n in sys.argv[3:]]
a=[i.resize((round(i.width*min(1,H/i.height)),round(i.height*min(1,H/i.height)))) for i in a]
c=Image.new('RGB',(sum(i.width+8 for i in a),H),(90,0,90)); x=0
for i in a: c.paste(i,(x,0)); x+=i.width+8
c.save(D+sys.argv[1]+'.png'); print(c.size)
