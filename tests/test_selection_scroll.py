"""Opt-in Windows UI regression: drag-select more than one screen while scrolling.
Requires a release build, rex, PowerShell.exe and websockets. Uses only a private
server, a temporary app profile and a generated shell transcript.
"""
import asyncio, json, os, socket, subprocess, tempfile, time
from pathlib import Path
import websockets
ROOT=Path(__file__).resolve().parents[1]; EXE=ROOT/'target/release/flex.exe'
def win(p): return subprocess.check_output(['wslpath','-w',str(p)],text=True).strip()
def clipboard():
    return subprocess.run(['powershell.exe','-NoProfile','-Command','Get-Clipboard -Raw'],text=True,capture_output=True,timeout=10).stdout
async def run(base, folder):
    async with websockets.connect(base.replace('http://','ws://')+'/api/control',subprotocols=['rex.control.v1']) as ws:
        await ws.send(json.dumps({'type':'hello','client':{'name':'selection-scroll-test'},'api_revision':13,'api_min_revision':8})); await ws.recv(); seq=0
        async def rpc(m,p):
            nonlocal seq; seq+=1; i=str(seq); await ws.send(json.dumps({'type':'request','id':i,'method':m,'payload':p}))
            while True:
                r=json.loads(await ws.recv())
                if r.get('id')==i and r.get('type')=='response':
                    assert not r.get('error'),r.get('error'); return r.get('payload',{})
        await rpc('session.attach_all',{'event_scope':'session'})
        made=await rpc('session.create',{'label':'selection scroll test','initial_windows':[{'layout':{'block':{'flavor':'com.superlogical.terminal.shell'}}}]})
        sid=made['session_id']; await rpc('session.attach',{'session_id':sid}); await asyncio.sleep(2)
        subprocess.run(['rex','--autostart=false','-S',base,'send','-s',sid,"seq -f 'line-%03g' 1 300; printf 'END-MARKER\\n'\r"],text=True,check=True)
        await asyncio.sleep(2)
        (folder/'appdata/flex').mkdir(parents=True)
        (folder/'appdata/flex/shrew.json').write_text(json.dumps({'servers':[],'settings':{'flex.sidebar':False,'flex.files_open':False,'flex.acrylic':False}}))
        pid=None
        try:
            script=f"$env:APPDATA='{win(folder/'appdata')}';$p=Start-Process '{win(EXE)}' -ArgumentList '{base}' -PassThru;$p.Id | Set-Content '{win(folder/'pid.txt')}'"
            import base64; subprocess.Popen(['powershell.exe','-NoProfile','-EncodedCommand',base64.b64encode(script.encode('utf-16le')).decode()])
            until=time.monotonic()+15
            while not (folder/'pid.txt').exists():
                assert time.monotonic()<until; await asyncio.sleep(.1)
            pid=int((folder/'pid.txt').read_text(encoding='utf-8-sig')); await asyncio.sleep(5)
            subprocess.run(['powershell.exe','-NoProfile','-Command','Set-Clipboard -Value baseline'],check=True)
            subprocess.run(['powershell.exe','-NoProfile','-File',win(ROOT/'tests/select_drag_scroll.ps1'),'-TestPid',str(pid),'-ExpectedExe',win(EXE)],check=True,timeout=25)
            copied=clipboard().replace('\r','').strip()
            print('COPIED',repr(copied[:120]),'... lines',len(copied.splitlines()),flush=True)
            assert copied != 'baseline', 'drag did not copy anything'
            lines=copied.splitlines()
            assert len(lines)>=30, f'selection did not span more than one screen: {len(lines)} lines'
            assert any('line-27' in l for l in lines), 'scrolled-away part is missing'
            assert any('line-29' in l for l in lines), 'latest part is missing'
        finally:
            if pid: subprocess.run(['powershell.exe','-NoProfile','-Command',f"$p=Get-Process -Id {pid} -ErrorAction SilentlyContinue;if($p -and $p.Path -eq '{win(EXE)}'){{Stop-Process -Id {pid}}}"],timeout=10)
            await rpc('session.destroy',{'session_id':sid})
def main():
    with tempfile.TemporaryDirectory(prefix='selection-scroll-',dir=ROOT/'dist') as tmp:
        folder=Path(tmp); (folder/'init.lua').write_text('')
        with socket.socket() as s: s.bind(('127.0.0.1',0)); port=s.getsockname()[1]
        base=f'http://127.0.0.1:{port}'
        with open(folder/'server.log','w') as log:
            server=subprocess.Popen(['rex','server','run','--listen',base,'--allow-anonymous','--restore=false','--state-dir',str(folder/'state'),'--config',str(folder/'init.lua')],stdout=log,stderr=log)
            try: time.sleep(1); asyncio.run(run(base,folder))
            finally: server.terminate(); server.wait(timeout=5)
if __name__=='__main__': main()
