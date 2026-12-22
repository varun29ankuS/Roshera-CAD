import sys,subprocess,shutil
for a in sys.argv[1:]:
    n,p,*b=a.split(',')
    subprocess.run([sys.executable,'crop.py',p,*b],check=True); shutil.copy('runs/crop.png','runs/t%s.png'%n)
