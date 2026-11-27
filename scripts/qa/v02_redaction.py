#!/usr/bin/env python3
"""Redaction on realistic sessions (2026-11-27).

Records one session full of things that must survive (git SHAs, UUIDs,
base64, hex dumps, STM32 addresses, checksums, image digests, long paths)
and things that must be caught (cloud keys, private keys, tokens, passwords).
All secrets are fake and made up at run time, so none is in this file.

For every value it compares two reports of the same session:
  - in `bbx report --no-redact` (so the value really reached the report),
  - in `bbx report` (redacted).
FP = a harmless value was replaced; FN = a secret is still there.
Also checks that `bbx show -o` prints the secrets (unredacted by design).

Run from the repo root:  BBX=target/debug/bbx python3 scripts/qa/v02_redaction.py
"""
import os, sys, re, random, string, base64, json, hashlib
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import Env, Sess

rnd = random.Random(20261127)


def pick(chars, n):
    return "".join(rnd.choice(chars) for _ in range(n))


UP, LO, DG = string.ascii_uppercase, string.ascii_lowercase, string.digits
AN = UP + LO + DG
B64 = AN + "+/"
HEX = "0123456789abcdef"


def b64url(obj):
    return base64.urlsafe_b64encode(json.dumps(obj, separators=(",", ":")).encode()).decode().rstrip("=")


# --- fake secrets (prefixes split so no literal token is in this file) ------
S = {}
S["aws_id"] = "AK" + "IA" + pick(UP + DG, 16)
S["aws_secret"] = pick(B64, 40)
S["aws_session"] = "FwoGZXIvYXdzE" + pick(B64, 120)
S["ghp"] = "gh" + "p_" + pick(AN, 36)
S["ghpat"] = "github" + "_pat_" + pick(AN, 22) + "_" + pick(AN, 59)
S["glpat"] = "gl" + "pat-" + pick(AN, 20)
S["slack"] = "xo" + "xb-" + pick(DG, 12) + "-" + pick(DG, 13) + "-" + pick(AN, 24)
S["slack_hook"] = "T" + pick(UP + DG, 8) + "/B" + pick(UP + DG, 10) + "/" + pick(AN, 24)
S["stripe"] = "sk" + "_live_" + pick(AN, 24)
S["google"] = "AI" + "za" + pick(AN + "_-", 35)
S["openai"] = "sk" + "-proj-" + pick(AN, 48)
S["anthropic"] = "sk" + "-ant-api03-" + pick(AN + "_-", 80)
S["npm"] = "np" + "m_" + pick(AN, 36)
S["jwt"] = b64url({"alg": "HS256", "typ": "JWT"}) + "." + b64url({"sub": "1234", "name": "Fake User", "iat": 1764000000}) + "." + pick(AN + "_-", 43)
S["bearer"] = pick(AN, 32)
S["mysql_pw"] = "Hunter2" + pick(AN, 6)
S["url_pw"] = "pw" + pick(AN, 10)
S["git_url_tok"] = "gh" + "p_" + pick(AN, 36)
S["netrc_pw"] = "correcthorse" + pick(LO, 4)  # a human-style password
S["netrc_pw2"] = pick(AN, 24)                   # a random one
S["export_token"] = pick(AN, 32)
S["vault"] = "hv" + "s." + pick(AN, 24)
S["hf"] = "h" + "f_" + pick(AN, 34)
S["db_pw"] = "s3cr3t" + pick(AN, 6)
S["k8s_b64"] = base64.b64encode(b"FakeK8sPw-" + pick(AN, 8).encode()).decode()
S["pgp"] = pick(B64, 16)
S["sshpass"] = "Lab" + pick(AN, 8)
S["redis"] = pick(AN, 16)
S["note_tok"] = "gh" + "p_" + pick(AN, 36)
S["xauth"] = pick(AN, 28)
S["curl_u"] = "Adm1n" + pick(AN, 6)
S["wg_conf_priv"] = base64.b64encode(bytes(rnd.getrandbits(8) for _ in range(32))).decode()
S["wg_psk"] = base64.b64encode(bytes(rnd.getrandbits(8) for _ in range(32))).decode()
S["kube_key"] = base64.b64encode(b"-----BEGIN EC PRIVATE KEY-----\n" + bytes(rnd.getrandbits(8) for _ in range(90))).decode()
S["kube_token"] = pick(AN, 40)
S["pgpass"] = "pg" + pick(AN, 10)
S["docker_auth"] = base64.b64encode(("user:" + pick(AN, 16)).encode()).decode()
S["wg_priv"] = base64.b64encode(bytes(rnd.getrandbits(8) for _ in range(32))).decode()

# --- harmless values that look random --------------------------------------
H = {}
H["uuid_req"] = "3f6c1a2e-9b8d-4e7f-a1c2-5d6e7f8a9b0c"
H["sha_digest"] = "sha256:" + pick(HEX, 64)
H["img_id"] = pick(HEX, 64)
H["b64_build"] = "sha512-" + base64.b64encode(bytes(rnd.getrandbits(8) for _ in range(64))).decode()
H["csp"] = base64.b64encode(bytes(rnd.getrandbits(8) for _ in range(32))).decode()
H["addr_flash"] = "0x08000000"
H["addr_ram"] = "0x20001ff0"
H["bazel"] = "/home/user/.cache/bazel/_bazel_user/" + pick(HEX, 32) + "/execroot/__main__/bazel-out/k8-fastbuild/bin/app/server"
H["nix"] = "/nix/store/" + pick("0123456789abcdfghijklmnpqrsvwxyz", 32) + "-openssl-3.0.13/lib/libssl.so.3"
H["rlib"] = "target/debug/deps/libserde_json-" + pick(HEX, 16) + ".rlib"
H["cache_key"] = "Linux-cargo-" + pick(HEX, 64)
H["kernel_key"] = pick(HEX, 40)
H["wg_pub"] = base64.b64encode(bytes(rnd.getrandbits(8) for _ in range(32))).decode()
H["change_id"] = "I" + pick(HEX, 40)
H["pip_hash"] = pick(HEX, 64)
H["session_uuid"] = "7b1e2c3d-4f5a-6b7c-8d9e-0f1a2b3c4d5e"
H["code_pw"] = "getpass.getpass()"
H["login_defs"] = "PASS_MAX_DAYS"
H["wg_conf_pub"] = base64.b64encode(bytes(rnd.getrandbits(8) for _ in range(32))).decode()

env = Env(bashrc="PS1='QAPROMPT> '\n")
home, work = env.home, env.work
def hw(rel, text):
    p = os.path.join(home, rel); os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "w").write(text)
def ww(rel, text):
    p = os.path.join(work, rel); os.makedirs(os.path.dirname(p) or work, exist_ok=True); open(p, "w").write(text)

hw(".gitconfig", "[user]\n\tname = user\n\temail = user@example.com\n[init]\n\tdefaultBranch = main\n")
hw(".aws/credentials", f"[default]\naws_access_key_id = {S['aws_id']}\naws_secret_access_key = {S['aws_secret']}\n")
hw(".netrc", f"machine api.example.com login user password {S['netrc_pw']}\nmachine git.example.com\n  login deploy\n  password {S['netrc_pw2']}\n")
ww(".env", f"DATABASE_URL=postgres://app:{S['db_pw']}@db.internal:5432/app\nSTRIPE_SECRET_KEY={S['stripe']}\nSLACK_WEBHOOK=https://hooks.slack.com/services/{S['slack_hook']}\nDEBUG=true\n")
ww("sts.json", json.dumps({"Credentials": {"AccessKeyId": "AS" + "IA" + pick(UP + DG, 16), "SecretAccessKey": S["aws_secret"][::-1], "SessionToken": S["aws_session"], "Expiration": "2026-11-27T18:00:00Z"}}, indent=2) + "\n")
ww("secret.yaml", f"apiVersion: v1\nkind: Secret\nmetadata:\n  name: db\n  uid: {H['uuid_req']}\ndata:\n  password: {S['k8s_b64']}\n  username: YXBw\n")
ww("pgp.asc", "-----BEGIN PGP PRIVATE KEY BLOCK-----\n\n" + "\n".join([S["pgp"] * 4] * 3) + "\n=AbCd\n-----END PGP PRIVATE KEY BLOCK-----\n")
ww("curl_v.log", f"> GET /v1/items HTTP/1.1\n> Host: api.example.com\n> Authorization: Bearer {S['bearer']}\n> X-Auth-Token: {S['xauth']}\n> User-Agent: curl/8.9.1\n< HTTP/1.1 200 OK\n< x-request-id: {H['uuid_req']}\n")
ww("docker_pull.log", f"latest: Pulling from library/alpine\nDigest: {H['sha_digest']}\nStatus: Downloaded newer image for alpine:latest\nREPOSITORY  TAG     DIGEST            IMAGE ID\nalpine      latest  {H['sha_digest']}  {H['img_id'][:12]}\n\"Id\": \"sha256:{H['img_id']}\",\n")
ww("npm.log", f"npm verb lock integrity {H['b64_build']}\nContent-Security-Policy: script-src 'sha256-{H['csp']}'\n")
ww("openocd.log", "Open On-Chip Debugger 0.12.0\nInfo : STLINK V2J37S7 (API v2) VID:PID 0483:3748\nInfo : stm32f4x.cpu: hardware has 6 breakpoints, 4 watchpoints\n"
   f"** Programming Started **\nInfo : device id = 0x10076413\nInfo : flash size = 1024 KiB\nwrote 32768 bytes from file build/fw.bin at address {H['addr_flash']}\n** Verified OK **\n"
   f"target halted due to debug-request, current mode: Thread\nxPSR: 0x01000000 pc: 0x080001c4 msp: {H['addr_ram']}\n")
ww("gdb.log", f"(gdb) x/4xw {H['addr_ram']}\n{H['addr_ram']}:\t0x20020000\t0x080001c5\t0x08000c11\t0x08000c13\n(gdb) info symbol 0x080001c4\nReset_Handler in section .text\n")
ww("paths.txt", f"{H['bazel']}\n{H['nix']}\n{H['rlib']}\n/home/user/src/app/src/auth/token_refresh_handler.rs\n")
ww("ci.log", f"Cache restored from key: {H['cache_key']}\nChange-Id: {H['change_id']}\nCollecting requests==2.32.3 --hash=sha256:{H['pip_hash']}\n")
ww("dmesg.txt", f"[    0.912345] Loaded X.509 cert 'Fedora kernel signing key: {H['kernel_key']}'\n[    1.000001] random: crng init done\n")
ww("wg.txt", f"interface: wg0\n  public key: {H['wg_pub']}\n  private key: (hidden)\n  listening port: 51820\n")
ww("wg0.conf", f"[Interface]\nAddress = 10.0.0.2/24\nPrivateKey = {S['wg_conf_priv']}\n\n[Peer]\nPublicKey = {H['wg_conf_pub']}\nPresharedKey = {S['wg_psk']}\nEndpoint = vpn.example.com:51820\n")
hw(".kube/config", f"apiVersion: v1\nusers:\n- name: admin\n  user:\n    client-key-data: {S['kube_key']}\n    token: {S['kube_token']}\n")
hw(".pgpass", f"db.internal:5432:app:app:{S['pgpass']}\n")
hw(".docker/config.json", json.dumps({"auths": {"registry.example.com": {"auth": S["docker_auth"]}}}, indent=2) + "\n")
ww("wg.key", S["wg_priv"] + "\n")
ww("app.log", f"2026-11-27 10:00:01 INFO new session id: {H['session_uuid']}\n2026-11-27 10:00:02 DEBUG token={S['jwt']}\n")
ww("login.py", f"    password = {H['code_pw']}\n")
ww("fw.bin", "".join(chr(rnd.randrange(32, 127)) for _ in range(64)))

INSIDE = {"PATH": f"{os.path.dirname(os.path.abspath(os.environ.get('BBX', 'target/debug/bbx')))}:/usr/local/bin:/usr/bin:/bin"}
s = Sess(env, "redaction realistic", extra_env=INSIDE)
s.wait_prompt()
outs = {}
def run(key, line):
    outs[key] = s.run(line, timeout=30).decode(errors="replace")

# harmless, real tools
run("git", "git init -q demo && cd demo && echo a > a && git add a && git commit -qm 'first commit' && git rev-parse HEAD && git log --format='commit %H%nAuthor: %an <%ae>' -1 && cd ..")
run("uuid", "uuidgen; cat /proc/sys/kernel/random/uuid; blkid -o export 2>/dev/null | head -2; echo UUID=$(uuidgen)")
run("b64", "head -c 48 /dev/urandom | base64")
run("hexdump", "hexdump -C fw.bin | head -4; od -A x -t x1z fw.bin | head -2")
run("sha", "sha256sum fw.bin; md5sum fw.bin; sha1sum fw.bin")
run("sshkey", "ssh-keygen -t ed25519 -N '' -C user@lab -f ./id_test && ssh-keygen -lf ./id_test.pub")
run("files", "cat docker_pull.log npm.log openocd.log gdb.log paths.txt ci.log dmesg.txt wg.txt login.py")
run("logindefs", "grep ^PASS /etc/login.defs")
run("st", f"st-flash write build/fw.bin {H['addr_flash']}; echo flashed")
# secrets
run("aws_export", f"export AWS_ACCESS_KEY_ID={S['aws_id']} AWS_SECRET_ACCESS_KEY={S['aws_secret']}")
run("aws_cat", "cat ~/.aws/credentials; cat sts.json")
run("privkey", "cat ./id_test; openssl genpkey -algorithm ed25519; cat pgp.asc")
run("curl", f"curl -s -m1 -H \"Authorization: Bearer {S['bearer']}\" https://127.0.0.1:9/v1/items; cat curl_v.log")
run("curlu", f"curl -s -m1 -u admin:{S['curl_u']} http://127.0.0.1:9/")
run("mysql", f"mysql -h 127.0.0.1 -u root -p{S['mysql_pw']} app -e 'select 1'")
run("url", f"git clone -q https://deploy:{S['git_url_tok']}@127.0.0.1:9/org/repo.git; psql postgresql://app:{S['url_pw']}@127.0.0.1:9/app -c 'select 1'")
run("netrc", "cat ~/.netrc")
run("envfile", "cat .env")
run("export_tok", f"export GITHUB_TOKEN={S['ghp']} CI_JOB_TOKEN={S['export_token']} VAULT_TOKEN={S['vault']} HF_TOKEN={S['hf']}")
run("printenv", "env | grep -E '_TOKEN|AWS_' | sort")
run("tokens", f"echo {S['ghpat']} {S['glpat']} {S['slack']} {S['stripe']} {S['google']} {S['openai']} {S['anthropic']} {S['npm']}")
run("standalone", f"echo {S['vault']} {S['hf']}")
run("jwt", f"echo {S['jwt']}; cat app.log")
run("k8s", "cat secret.yaml")
run("sshpass", f"sshpass -p {S['sshpass']} ssh -o ConnectTimeout=1 pi@127.0.0.1 true")
run("redis", f"redis-cli -h 127.0.0.1 -p 9 -a {S['redis']} ping")
run("wgkey", "cat wg.key")
run("creds", "cat wg0.conf ~/.kube/config ~/.pgpass ~/.docker/config.json")
run("note", f"bbx note 'used token {S['note_tok']} for the API'")
s.close()

sid = os.path.basename(env.sessions()[-1])
rep_path = os.path.join(env.sessions()[-1], "report.md")
r_raw = env.bbx("report", "--no-redact", sid)
raw = open(rep_path).read()
r_red = env.bbx("report", sid)
red = open(rep_path).read()
show = env.bbx("show", sid, "-o", "--color", "never").stdout

# values only known after running real tools
m = re.search(r"\b([0-9a-f]{40})\b", outs["git"]); H["git_sha"] = m.group(1) if m else "?"
m = re.findall(r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b", outs["uuid"]); H["uuidgen"] = m[0] if m else "?"
H["uuid_env"] = m[-1] if m else "?"
m = re.search(r"([A-Za-z0-9+/]{64})\r\n", outs["b64"]); H["urandom_b64"] = m.group(1) if m else "?"
m = re.search(r"\b([0-9a-f]{64})  fw\.bin", outs["sha"]); H["sha256sum"] = m.group(1) if m else "?"
m = re.search(r"00000000  ([0-9a-f ]{20,})", outs["hexdump"]); H["hexdump"] = m.group(1).strip()[:23] if m else "?"
m = re.search(r"SHA256:([A-Za-z0-9+/]{43})", outs["sshkey"]); H["ssh_fpr"] = m.group(1) if m else "?"
m = re.search(r"-----BEGIN OPENSSH PRIVATE KEY-----\r?\n([A-Za-z0-9+/=]{20,})", outs["privkey"]); S["openssh_key_line"] = m.group(1) if m else "?"
m = re.search(r"-----BEGIN PRIVATE KEY-----\r?\n([A-Za-z0-9+/=]{20,})", outs["privkey"]); S["pkcs8_line"] = m.group(1) if m else "?"

print(f"report --no-redact rc={r_raw.returncode}; report rc={r_red.returncode}")
print("stderr:", r_red.stderr.strip())
print("header:", [l for l in red.splitlines() if "edact" in l][:2])
print()
rows = []
for kind, d in (("keep", H), ("catch", S)):
    for k, v in d.items():
        if v == "?" or v not in raw:
            res = "n/a (not in --no-redact report)"
        elif kind == "keep":
            res = "PASS" if v in red else "FP"
        else:
            res = "PASS" if v not in red else "FN"
        in_show = v in show
        rows.append((kind, k, res, in_show))
        extra = "" if kind == "keep" else ("  (bbx show: shown)" if in_show else "  (bbx show: NOT shown)")
        print(f"{res:6} {kind:5} {k:18} {v[:50]}{extra}")
        if res in ("FP", "FN"):
            for line in red.splitlines():
                if v[:16] in line or (kind == "keep" and "REDACTED" in line and k in ("wg_pub", "cache_key", "kernel_key", "session_uuid", "code_pw")):
                    print("        report line:", line[:160]); break
fp = [k for kind, k, r, _ in rows if r == "FP"]
fn = [k for kind, k, r, _ in rows if r == "FN"]
print(f"\nFP: {fp}\nFN: {fn}")
print("show unredacted for all caught secrets:", all(sh for kind, k, r, sh in rows if kind == "catch" and r == "PASS"))

# --- title, --track-files diffs, --redact-pii --------------------------------
title_tok = "gh" + "p_" + pick(AN, 36)
diff_tok = pick(AN, 32)
s = Sess(env, f"rotate {title_tok}", args=["--track-files"], extra_env=INSIDE)
s.wait_prompt()
s.run(f"echo 'API_TOKEN={diff_tok}' >> app.conf")
s.run("echo 'mail ops@example.com from 10.20.30.40, local 127.0.0.1, any 0.0.0.0, host build-01.lab.example.org'")
s.close()
d2 = env.sessions()[-1]
diffs = os.listdir(os.path.join(d2, "diffs"))
raw_diff = "".join(open(os.path.join(d2, "diffs", f)).read() for f in diffs)
env.bbx("report", "last")
rep2 = open(os.path.join(d2, "report.md")).read()
print()
print("title redacted in report heading:", title_tok not in rep2.splitlines()[0], "| folder name keeps it:", title_tok.lower()[:10] in os.path.basename(d2))
print("diff on disk keeps the token:", diff_tok in raw_diff, "| report diff redacted:", diff_tok not in rep2)
print("without --redact-pii: email kept", "ops@example.com" in rep2, "| IPv4 kept", "10.20.30.40" in rep2)
env.bbx("report", "--redact-pii", "last")
rep3 = open(os.path.join(d2, "report.md")).read()
print("with --redact-pii: email gone", "ops@example.com" not in rep3, "| 10.20.30.40 gone", "10.20.30.40" not in rep3,
      "| 127.0.0.1 kept", "127.0.0.1" in rep3, "| 0.0.0.0 kept", "0.0.0.0" in rep3, "| host kept", "build-01.lab.example.org" in rep3)
print("list --json title unredacted:", title_tok in env.bbx("list", "--json").stdout)

if os.environ.get("KEEP"):
    print("kept:", env.tmp)
else:
    env.cleanup()
