import sys
from PIL import Image
# montage.py OUT COLS IMG...  (put pictures next to each other)
out, cols, files = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
ims=[Image.open(f).convert('RGB') for f in files]; w=max(i.width for i in ims); h=max(i.height for i in ims)
rows=(len(ims)+cols-1)//cols; m=Image.new('RGB',(w*cols+8*(cols-1),h*rows+8*(rows-1)),(255,0,255))
for n,i in enumerate(ims): m.paste(i,((n%cols)*(w+8),(n//cols)*(h+8)))
m.save(out)
