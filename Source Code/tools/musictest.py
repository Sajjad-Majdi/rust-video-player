"""Hidden, silent end-to-end test of the music part. usage: python musictest.py <exe> [formats modes broken mixed resume many]. Songs: musicfiles.py <this folder>/media"""
import sys, os, json, time, subprocess, shutil, ctypes
sys.stdout.reconfigure(encoding="utf-8")
exe=sys.argv[1]; only=sys.argv[2:] ; W=os.path.dirname(os.path.abspath(__file__)); M=os.path.join(W,"media")
bad=0
def ck(n,ok,info=""):
    global bad
    if not ok: bad+=1
    print(("ok   " if ok else "FAIL ")+n, "" if ok else info, flush=True)
class P:
    n=0
    def __init__(s,data="d",fresh=True,args=()):
        P.n+=1; s.pipe=r"\\.\pipe\rvp-mt-%d-%d"%(os.getpid(),P.n); s.data=os.path.join(W,"data_"+data)
        if fresh: shutil.rmtree(s.data,ignore_errors=True)
        os.makedirs(s.data,exist_ok=True)
        e=dict(os.environ,RVP_PIPE=s.pipe,RVP_DATA_DIR=s.data,RVP_AO="null")
        s.p=subprocess.Popen([exe,"--hidden",*args],env=e,creationflags=0x08000000); s.f=None
        for _ in range(150):
            try: s.f=open(s.pipe,"r+b",buffering=0); break
            except OSError: time.sleep(.05)
        assert s.f,"no pipe"
    def __call__(s,c):
        s.f.write((c+"\n").encode()); b=b""
        while not b.endswith(b"\n"):
            x=s.f.read(1<<20)
            if not x: break
            b+=x
        t=b.decode("utf-8","replace").strip()
        try: return json.loads(t)
        except Exception: return t
    def st(s): return s("state")
    def wait(s,f,t=6):
        e=time.time()+t
        while time.time()<e:
            x=s.st()
            if f(x): return x
            time.sleep(.04)
        return s.st()
    def op(s,*p): return s("open "+os.path.join(M,*p))
    def quit(s):
        try: s("quit")
        except Exception: pass
        try: s.p.wait(8); return s.p.returncode
        except Exception: s.p.kill(); return "killed"
def T(x): return (x.get("music_title"),x.get("music_artist"),x.get("music_album"))
ready=lambda x: x.get("music_cover_done") and x.get("duration",0)>0 and not x.get("loading")
def formats():
    p=P(); F="formats"
    exp={"01 cp1256.mp3":("بهار من","شادمهر عقیلی","دهاتی"),"02.m4a":("M4A تست","خواننده","Album4"),"03.flac":("Flac song","Flac Artist","AlbumF"),"04.ogg":("Ogg song","Ogg Artist","AlbumO"),"05.opus":("Opus آهنگ","Opus Artist","AlbumP"),"06.wma":("Wma song","Wma Artist","AlbumW"),"07.wav":("Wav song","Wav Artist","AlbumV"),"08 latin.mp3":("Jóga","Björk","Homogénic Motörhead Céline"),"09 Artist X - Title Y.mp3":("Title Y","Artist X",""),"10.aiff":("Aiff song","Aiff Artist","AlbumA"),"11 surround.ac3":("11 surround","",""),"12 moji16.mp3":("شادمهر","محسن چاوشی",""),"13 id3v1.mp3":("سلام","ابی","خلیج")}
    cov={"01 cp1256.mp3":[720,720],"02.m4a":[720,720],"03.flac":[480,720]}
    for f,e in exp.items():
        p.op(F,f); x=p.wait(lambda x: ready(x) and x.get("title") and x["music_spectrum_secs"]>7.8)
        ck("tags "+f,T(x)==e,(T(x),e)); ck(" cover",x["music_cover_size"]==cov.get(f),x["music_cover_size"])
        ck(" play",x["music"] and x["duration"]>7.5 and x["duration"]<8.6 and x["video_size"] is None and not x["error"],(x["music"],x["duration"],x["video_size"],x["error"]))
        ck(" spectrum",7.8<=x["music_spectrum_secs"]<=8.4,x["music_spectrum_secs"])
        if x["music_cover_colors"]: print("     colors",["%06x"%c for c in x["music_cover_colors"]])
    x=p.wait(lambda x:x["music_playlist_tags"]==13); ck("list tags 13",x["music_playlist_tags"]==13 and x["playlist_count"]==13,x["music_playlist_tags"])
    print("     ",p("pllist"))
    p.op("foldercov","a.mp3"); x=p.wait(ready); ck("folder cover",x["music_cover_size"]==[480,720],x["music_cover_size"])
    p.op("badcov","a.mp3"); x=p.wait(ready); ck("bad cover",x["music_cover_size"] is None and not x["error"],x["music_cover_size"])
    ck("exit",p.quit()==0)
def seq(p,n,key="playlist_index"):
    out=[];t=time.time()
    while len(out)<n and time.time()-t<7*n:
        x=p.st(); i=x[key]
        if not out or out[-1]!=i: out.append(i)
        time.sleep(.1)
    return out
def modes():
    p=P(); p.op("modes","t4.mp3"); x=p.wait(lambda x:x["playlist_count"]==5 and x["position"]>.2)
    ck("5 songs",x["playlist_count"]==5 and x["playlist_index"]==3,x["playlist_index"]); ck("sleep=system",x["sleep_inhibit"]=="system",x["sleep_inhibit"])
    ck("default repeat_all",x["play_mode"]=="repeat_all",x["play_mode"]); ck("next title",x["next_title"] is not None and x["has_next"] and x["has_prev"],(x["next_title"],x["prev_title"]))
    s=seq(p,4); ck("repeat all wraps",s==[3,4,0,1],s)
    p("playmode repeat_one"); a=p.st()["playlist_index"]; time.sleep(9.5); x=p.st(); ck("repeat one stays",x["playlist_index"]==a and not x["paused"] and x["position"]<4.2 and not x["eof_reached"],(a,x["playlist_index"],x["position"],x["eof_reached"]))
    p("next"); x=p.wait(lambda x:x["playlist_index"]!=a); ck("repeat one next",x["playlist_index"]==(a+1)%5,x["playlist_index"])
    p("prev"); x=p.wait(lambda x:x["playlist_index"]==a); ck("repeat one prev",x["playlist_index"]==a)
    p("playmode shuffle"); cur=p.st()["playlist_index"]; played=[cur]; agree=True
    for k in range(14):
        want=p.st()["next_title"]; p("next"); time.sleep(.25); x=p.st(); agree&=(want==x["title"] or want==os.path.splitext(os.path.basename(x["path"] if "path" in x else ""))[0]); played.append(x["playlist_index"])
    print("     shuffle",played); ck("shuffle 1st cycle all",sorted(played[:5])==[0,1,2,3,4],played); ck("2nd cycle all",sorted(played[5:10])==[0,1,2,3,4]); ck("no twice in a row",all(a!=b for a,b in zip(played,played[1:]))); ck("next title agrees",agree,(want,x["title"]))
    back=[]
    for k in range(4): p("prev"); time.sleep(.2); back.append(p.st()["playlist_index"])
    ck("prev walks back",back==played[::-1][1:5],(back,played[::-1][1:5]))
    s=seq(p,3); ck("shuffle eof goes on",len(s)==3,s)
    ck("exit",p.quit()==0); p=P(fresh=False); x=p.st(); ck("mode remembered",x["play_mode"]=="shuffle",x["play_mode"])
    p("playmode repeat_all"); p.op("one","single.mp3"); p.wait(lambda x:x["position"]>.2); time.sleep(10.8); x=p.st(); ck("one song repeats",x["position"]<3 and not x["paused"] and not x["has_next"],(x["position"],x["paused"])); 
    p("pause"); time.sleep(.2); ck("sleep off when paused",p.st()["sleep_inhibit"]=="off"); p.quit()
def broken():
    p=P(); p.op("broken","b1.mp3"); time.sleep(3); x=p.st(); ck("all broken stops with error",bool(x["error"]),x["error"]); i=x["playlist_index"]; time.sleep(1.5); ck("no loop",p.st()["playlist_index"]==i); print("     ",x["error"])
    p.op("partbroken","t2.mp3"); s=seq(p,3); ck("broken one skipped",s[0]==1 and s[-1]==3,s); x=p.wait(lambda x:x["position"]>.3); ck("no error left",not x["error"],x["error"])
    p("prev"); time.sleep(.8); x=p.st(); ck("prev over the broken one",x["playlist_index"]==1,x["playlist_index"]); p.quit()
def mixed():
    p=P(); p("vol 80"); p.op("mixed","film.mkv"); x=p.wait(lambda x:x["video_size"] and x["playlist_count"]); ck("film",not x["music"] and x["playlist_count"]==1 and x["sleep_inhibit"]=="display",(x["music"],x["playlist_count"],x["sleep_inhibit"])); p("vol 30"); 
    tr=p("tracks"); print("     tracks",str(tr)[:300])
    p("close"); p.op("mixed","s1.mp3"); x=p.wait(lambda x:x["playlist_count"]==2 and x["position"]>.1); ck("songs list",x["music"] and x["playlist_count"]==2,x["playlist_count"]); v0=x["volume"]; ck("own volume",v0!=30,v0); p("vol 55")
    p("seek 1.2"); time.sleep(.3); a=p("subtext"); p("seek 4"); time.sleep(.3); b=p("subtext"); p("seek 6.5"); time.sleep(.3); c=p("subtext"); p("seek 12.2"); time.sleep(.3); d=p("subtext"); print("     lrc",a,b,c,d); ck("lrc","سلام" in str(a) and "دنیا" in str(b) and "تکرار" in str(d))
    p.op("mixed","film.mkv"); x=p.wait(lambda x:x["video_size"]); ck("film volume back",x["volume"]==30,x["volume"]); ck("film: no lrc",not any(str(p("subtext")).count(w) for w in ("تکرار",)))
    p("close"); p.op("mixed","s2.mp3"); x=p.wait(lambda x:x["position"]>.1); ck("music volume back",x["volume"]==55,x["volume"])
    p("plmove 1 0"); l1=p("pllist"); p.op("mixed","film.mkv"); p.wait(lambda x:x["video_size"]); p("close"); p.op("mixed"); x=p.wait(lambda x:x["video_size"] is not None); ck("folder opens film",not x["music"]); p.op("mixed","s1.mp3"); p.wait(lambda x:x["playlist_count"]==2); time.sleep(.3); l2=p("pllist"); print("     ",l1,"\n     ",l2)
    p("close"); p.op("modes"); x=p.wait(lambda x:x["position"]>.1 and x["playlist_count"]==5); ck("folder opens 1st song",x["music"] and x["playlist_index"]==0)
    x=p("close"); x=p.st(); ck("closed",not x["music"] and not x["music_title"],x["music"]); p.quit()
def resume():
    p=P(); p.op("long","song4.mp3"); p.wait(lambda x:x["duration"]>1); t=time.time(); x=p.wait(lambda x:x["music_spectrum_secs"]>239,15); print("     4 min spectrum in %.2f s more"%(time.time()-t)); p("seek 100"); time.sleep(.6); p.op("long2","book.m4b.mp3"); p.wait(lambda x:x["duration"]>1000); p("seek 600"); time.sleep(.8); p.op("long","song4.mp3"); x=p.wait(lambda x:x["position"]>0 and x["duration"]<300); ck("short song from 0",x["position"]<3,x["position"])
    p.op("long2","book.m4b.mp3"); t=time.time(); x=p.wait(lambda x:x["duration"]>1000 and x["position"]>500); ck("long resumes",abs(x["position"]-600)<5,x["position"]); x=p.wait(lambda x:x["music_spectrum_secs"]>5); print("     resume spectrum",x["music_spectrum_secs"],"after %.2f"%(time.time()-t)); p.quit()
    print("     resume file",open(os.path.join(p.data,"resume.json"),encoding="utf-8").read()[:500] if os.path.exists(os.path.join(p.data,"resume.json")) else os.listdir(p.data))
def many():
    p=P(); t=time.time(); p.op("many","song 1500.mp3"); x=p.wait(lambda x:x["music_playlist_tags"]>=2000,30); print("     2000 tags in %.2f s"%(time.time()-t)); ck("2000",x["music_playlist_tags"]==2000 and x["playlist_index"]==1500,(x["music_playlist_tags"],x["playlist_index"]))
    t=time.time()
    for i in range(30): p("next")
    print("     30 next in %.2f s"%(time.time()-t)); x=p.wait(lambda x:x["position"]>.2); ck("after 30 next",x["playlist_index"]==1530,x["playlist_index"]); ck("exit",p.quit()==0)
for f in (formats,modes,broken,mixed,resume,many):
    if only and f.__name__ not in only: continue
    print("==",f.__name__)
    try: f()
    except Exception as e: bad+=1; print("CRASH",repr(e)); import traceback; traceback.print_exc()
print("BAD",bad)
