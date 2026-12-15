#!/usr/bin/env python3
"""Build a native gardend archive, verify its contents, and smoke it before staging."""
import argparse
import gzip
import hashlib
import http.client
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tarfile
import tempfile
import time
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[2]
NOTICES = ("LICENSE", "NOTICE.md", "THIRD-PARTY-NOTICES.txt")
TARGETS = {("Darwin","arm64"): "aarch64-apple-darwin", ("Darwin","x86_64"): "x86_64-apple-darwin",
           ("Linux","aarch64"): "aarch64-unknown-linux-gnu", ("Linux","x86_64"): "x86_64-unknown-linux-gnu"}


def git(*args):
    return subprocess.check_output(["git",*args],cwd=ROOT,text=True).strip()


def digest(path):
    result = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024*1024), b""):
            result.update(chunk)
    return result.hexdigest()


def smoke(exe, work):
    profile=work/"profile"
    home=work/"home"
    for path in (profile,home):
        path.mkdir(mode=0o700)
    env={"HOME":str(home),"PATH":os.defpath,"GARDEN_PROFILE_DIR":str(profile),
         "GARDEN_LOOPBACK_HOST":"127.0.0.1","GARDEN_LOOPBACK_PORT":"0","RUST_LOG":"warn"}
    proc=subprocess.Popen([exe],cwd=work,env=env,stdin=subprocess.DEVNULL,
                          stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,umask=0o077)
    try:
        deadline=time.monotonic()+30
        while time.monotonic()<deadline:
            if proc.poll() is not None:
                raise RuntimeError(f"packaged gardend exited before readiness: {proc.returncode}")
            try:
                m=json.loads((profile/"loopback.json").read_bytes())
                addr=urlsplit(m["mcpUrl"])
                if m["pid"]!=proc.pid or addr.hostname!="127.0.0.1" or addr.scheme!="http" or addr.path!="/mcp":
                    raise RuntimeError("unexpected identity or endpoint in private smoke manifest")
                conn=http.client.HTTPConnection("127.0.0.1",addr.port,timeout=2)
                try:
                    conn.request("GET","/health")
                    r=conn.getresponse()
                    data=json.loads(r.read(8192))
                    if r.status==200 and data.get("status")=="ok":
                        break
                finally:
                    conn.close()
            except (KeyError, OSError, http.client.IncompleteRead, json.JSONDecodeError):
                pass
            time.sleep(.1)
        else:
            raise RuntimeError("packaged gardend did not become ready")
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
            raise
    if proc.returncode!=0:
        raise RuntimeError(f"unclean shutdown: {proc.returncode}")


def main():
    p=argparse.ArgumentParser(description=__doc__)
    group=p.add_mutually_exclusive_group(required=True)
    group.add_argument("--tag",help="Build from this exact clean checked-out release tag")
    group.add_argument("--test-binary",type=Path,help="Package and test a supplied binary; never produces a release-named asset")
    p.add_argument("--output",type=Path,required=True)
    a=p.parse_args()
    target=TARGETS.get((platform.system(),platform.machine()))
    if not target:
        p.error("unsupported native platform")
    commit=None
    if a.tag:
        metadata=json.loads(subprocess.check_output(
            ["cargo","metadata","--format-version","1","--no-deps","--locked"],cwd=ROOT/"src-tauri"))
        version=next(pkg["version"] for pkg in metadata["packages"] if pkg["name"]=="garden")
        if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9.-]+)?",a.tag) or a.tag!="v"+version:
            p.error("tag must match the crate version")
        commit=git("rev-parse","HEAD")
        if git("rev-parse","--verify","refs/tags/"+a.tag+"^{commit}")!=commit or git("status","--porcelain"):
            p.error("build requires a clean checkout of the exact release tag")
        target_dir=Path(os.environ.get("CARGO_TARGET_DIR",ROOT/"src-tauri/target")).resolve()
        subprocess.run(["cargo","build","--locked","--release","--no-default-features","--features","headless",
                        "--example","gardend","--target",target,"--target-dir",target_dir],cwd=ROOT/"src-tauri",check=True)
        binary=target_dir/target/"release/examples/gardend"
    else:
        binary=a.test_binary.resolve(strict=True)
    stem=f"mycl-headless-{a.tag or 'LOCAL-TEST'}-{target}"
    out=a.output.resolve()
    out.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        stage=Path(tmp)
        archive=stage/(stem+".tar.gz")
        with archive.open("xb") as raw, gzip.GzipFile(filename="",fileobj=raw,mode="wb",mtime=0) as gz, tarfile.open(fileobj=gz,mode="w|") as tar:
            for name,path in [("gardend",binary),*((name,ROOT/name) for name in NOTICES)]:
                with path.open("rb") as source:
                    info=tarfile.TarInfo(name)
                    info.size=os.fstat(source.fileno()).st_size
                    info.mode=0o755 if name=="gardend" else 0o644
                    tar.addfile(info,source)
        # Test the archive bytes, not the build output. Only extract known regular files.
        with tarfile.open(archive) as tar:
            members=tar.getmembers()
            if [m.name for m in members]!=["gardend",*NOTICES] or not all(m.isfile() for m in members):
                raise ValueError("unexpected archive layout")
            exe=stage/"gardend"
            with exe.open("xb") as dest, tar.extractfile(members[0]) as source:
                shutil.copyfileobj(source,dest)
            exe.chmod(members[0].mode)
        smoke(exe,stage)
        manifest=stage/(stem+".json")
        manifest.write_text(json.dumps(dict(schemaVersion=1,tag=a.tag,commit=commit,target=target,
            asset=archive.name,size=archive.stat().st_size,sha256=digest(archive),
            executable="gardend",executableSha256=digest(exe)),indent=2)+"\n")
        # Never overwrite earlier release evidence. Publish the descriptor last.
        os.link(archive,out/archive.name)
        try:
            os.link(manifest,out/manifest.name)
        except OSError:
            (out/archive.name).unlink()
            raise
        print(f"PASS: packaged boot, health, shutdown; {out/archive.name}; {out/manifest.name}")


if __name__=="__main__":
    main()
