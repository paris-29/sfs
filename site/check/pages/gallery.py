# Draws the picture for the lockers demo: python3 site/check/pages/gallery.py (needs Pillow)
from PIL import Image, ImageDraw
import random
random.seed(7)
W,H=1400,900
im=Image.new("RGB",(W,H),(253,218,36)); d=ImageDraw.Draw(im)
cols,rows=9,4; m=70; g=14
w=(W-2*m-(cols-1)*g)/cols; h=(H-2*m-(rows-1)*g)/rows
for r in range(rows):
  for c in range(cols):
    x=m+c*(w+g); y=m+r*(h+g); o=(r,c)==(1,5)
    f=(255,255,255) if o else (15+random.randint(0,10),)*3
    d.rounded_rectangle((x,y,x+w,y+h),8,fill=f)
    if not o:
      for i in range(4): d.rectangle((x+w*.25,y+h*.12+i*9,x+w*.75,y+h*.12+i*9+3),fill=(253,218,36))
      d.rectangle((x+w*.82,y+h*.5,x+w*.88,y+h*.62),fill=(253,218,36))
    else:
      for i,l in enumerate((.62,.7,.5,.66,.4)): d.rectangle((x+w*.15,y+h*(.16+i*.13),x+w*(.15+l),y+h*(.16+i*.13)+7),fill=(15,15,15) if i==0 else (190,190,184))
      d.rectangle((x+w*.15,y+h*.82,x+w*.5,y+h*.9),fill=(253,218,36))
px=im.load()
for _ in range(90000):
  x,y=random.randrange(W),random.randrange(H); p=px[x,y]; k=random.choice((-9,9)); px[x,y]=tuple(max(0,min(255,v+k)) for v in p)
im.save(__file__.replace("gallery.py","gallery/lockers.png"),optimize=True)
