"""Create disposable loopback fixtures and verify ownership before writing."""
import os
from pathlib import Path
import subprocess
import tempfile
import time

def cli(port, *args):
    return subprocess.check_output(["redis-cli","-h","127.0.0.1","-p",str(port),"--raw",*args],
                                   stderr=subprocess.DEVNULL, text=True, timeout=4).strip()

def until(probe):
    for _ in range(150):
        try:
            if probe():
                return
        except subprocess.CalledProcessError:
            pass
        time.sleep(.1)
    raise RuntimeError("Redis fixture did not become ready")

def run(folder, processes):
    single = 17849
    nodes = [17850,17851,17852]
    endpoints = ["127.0.0.1:"+str(p) for p in nodes]
    for port in [single]+nodes:
        work = Path(folder)/str(port)
        work.mkdir()
        args = ["redis-server","--bind","127.0.0.1","--port",str(port),
                "--save","","--dir",str(work),"--logfile",str(work/"server.log")]
        if port in nodes:
            args.extend(["--cluster-enabled","yes","--cluster-config-file","nodes.conf",
                         "--cluster-node-timeout","3000"])
        proc = subprocess.Popen(args)
        processes.append(proc)
        until(lambda: ("process_id:"+str(proc.pid)) in cli(port,"info","server").splitlines())
        assert proc.poll() is None
    subprocess.run(["redis-cli","--cluster","create",*endpoints,"--cluster-yes"],
                   check=True,timeout=30,stdout=subprocess.DEVNULL)
    until(lambda: all("cluster_state:ok" in cli(p,"cluster","info") for p in nodes))
    data="".join(f"SET order:{i} test\r\n" for i in range(1,10001))
    subprocess.run(["redis-cli","-p",str(single),"--pipe"],input=data,text=True,check=True)
    assert cli(single,"dbsize")=="10000"
    for i in range(36):
        out=subprocess.check_output(["redis-cli","-c","-p",str(nodes[0]),"set",f"job:{{{i}}}:status","ok"],text=True)
        assert out.strip()=="OK"
    assert all(int(cli(p,"dbsize")) for p in nodes)
    env=dict(os.environ,TINYBADIS_TEST_PORT=str(single),TINYBADIS_CLUSTER_PORTS=",".join(map(str,nodes)))
    subprocess.run(["cargo","test","--locked","--","--include-ignored"],check=True,env=env)
    for p in [single]+nodes:
        print(p,*[v for v in cli(p,"info","commandstats").splitlines() if v.startswith("cmdstat_scan:")])
if __name__=="__main__":
    with tempfile.TemporaryDirectory() as root:
        processes=[]
        try:
            run(root,processes)
        finally:
            for p in processes:
                if p.poll() is None:
                    p.terminate()
            for p in processes:
                p.wait(timeout=8)
