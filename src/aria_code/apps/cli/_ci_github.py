"""Fetch one GitHub CI attempt; success requires exact job and step evidence."""
import argparse
import json
import os
import re
import shutil
import subprocess
import tempfile
import urllib.error
from ._ci_receipt import read, verify

API='https://api.github.com'
MAX=8*1024*1024
class GhUnavailable(ValueError):
    def __init__(self, reason, *, http=None):
        super().__init__(reason)
        self.http = http

def api_http_error(stderr):
    if len(stderr) > 16384:
        return None
    findings = re.findall(rb'^gh: [^\r\n]{1,512} \(HTTP ([45]\d\d)\)\r?$', stderr, re.M)
    return int(findings[0]) if len(findings) == 1 else None


class Gh:
    """Use the installed GitHub CLI; do not read or export its credential."""
    def __init__(self):
        self.binary=shutil.which('gh')
        self.env=dict(os.environ,GH_PROMPT_DISABLED='1',GH_NO_UPDATE_NOTIFIER='1',GH_PAGER='cat')
        for key in ('GH_DEBUG','GH_TOKEN','GITHUB_TOKEN'):
            self.env.pop(key,None)
        if not self.binary:
            raise GhUnavailable('github_cli_missing')
        r=subprocess.run([self.binary,'auth','status','--hostname','github.com'],env=self.env,
                         stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,timeout=15)
        if r.returncode:
            raise GhUnavailable('github_cli_auth_unavailable')

    def __call__(self,path,*,log=False):
        if not re.fullmatch(r'/repos/[A-Za-z0-9_-][A-Za-z0-9_.-]*/[A-Za-z0-9_-][A-Za-z0-9_.-]*/actions/(?:runs/\d+/attempts/\d+(?:/jobs\?per_page=100(?:&page=\d+)?)?|jobs/\d+/logs)',path):
            raise GhUnavailable('unsupported_github_cli_route')
        with tempfile.TemporaryFile() as f, tempfile.TemporaryFile() as diag:
            r=subprocess.run([self.binary,'api','--hostname','github.com','--method','GET',path.lstrip('/')],
                             env=self.env,stdout=f,stderr=diag,timeout=25)
            if r.returncode:
                diag.seek(0)
                raise GhUnavailable('github_cli_job_log_unavailable' if log else 'github_cli_read_failed',
                                    http=api_http_error(diag.read(16385)))
            f.seek(0)
            data=f.read(MAX+1)
        if len(data)>MAX:
            raise GhUnavailable('response_too_large')
        return data.decode('utf-8',errors='replace') if log else json.loads(data)

WORKSPACE_PYTEST = 'cd -- "$GITHUB_WORKSPACE" && pwd -P && pytest'
_CHECKOUT = 'Syncing repository: '


def _checkout_path(lines):
    found = [m[1] for line in lines
             if (m := re.fullmatch(r"Working directory is '(/[^']+)'", line))]
    if len(found) != 1 or any(part in ('', '.', '..') for part in found[0][1:].split('/')):
        return None
    return found[0]


def excerpt(log, repo, command):
    lines=[re.sub(r'^\d{4}-\d\d-\d\dT\S+\s','',re.sub(r'\x1b\[[0-9;]*m','',line),count=1)
           for line in log.splitlines()]
    positions=[i for i,l in enumerate(lines) if l=='Syncing repository: '+repo]
    if len(positions)!=1:
        return None,[]
    left=positions[0]
    right=next((i for i in range(left+1,len(lines)) if lines[i].startswith('Syncing repository: ')),len(lines))
    rev=[(i,lines[i+1]) for i in range(left+1,right-1)
         if lines[i].startswith('[command]') and lines[i].endswith('git log -1 --format=%H')]
    starts=[i for i,l in enumerate(lines) if l=='##[group]Run '+command]
    if len(rev)!=1 or len(starts)!=1:
        return None,[]
    start=starts[0]
    if start <= rev[0][0] + 1:
        return None,[]
    end = next((i for i in range(start + 1, len(lines))
                if lines[i].startswith(('##[group]', _CHECKOUT))), len(lines))
    summary_start = start + 1
    if start >= right:
        # The command must explicitly enter the workspace and print its physical
        # path before running pytest; a subdirectory checkout alone proves nothing.
        if re.fullmatch(re.escape(WORKSPACE_PYTEST) + r'(?: [A-Za-z0-9_./=:-]+)*', command) is None:
            return None,[]
        root = _checkout_path(lines[left + 1:right])
        if root is None:
            return None,[]
        bounds = [i for i in range(right, start) if lines[i].startswith(_CHECKOUT)] + [start]
        for a, b in zip(bounds, bounds[1:]):
            dep = _checkout_path(lines[a + 1:b])
            if dep is None or not dep.startswith(root + '/'):
                return None,[]
        header_end = next((i for i in range(start + 1, end) if lines[i] == '##[endgroup]'), end)
        if header_end + 1 >= end or lines[header_end + 1] != root:
            return None,[]
        summary_start = header_end + 2
    else:
        end = min(end, right)
    return rev[0][1],[l for l in lines[summary_start:end] if
        re.match(r'^\d+ passed|^\s*Tests\s+\d+|^# (tests|pass|fail|skipped) \d+$',l)]

def hold(reason, **details):
    return dict(status='unverified',reason=reason,passed=None,skipped=None,**details)

DIAGNOSES = {
    'ci_failed': ('CI 已失败', '查看对应的 GitHub 运行、作业或测试步骤。'),
    'logs_unavailable': ('日志无法读取', '检查该作业日志的访问权限或保留期限；没有日志不代表测试失败。'),
    'evidence_mismatch': ('证据对不上', '核对提交、运行批次、作业、测试命令和日志摘要。'),
    'ci_not_completed': ('CI 未得到可验收结果', '检查运行是否仍在进行、被取消或跳过。'),
    'github_unavailable': ('GitHub 记录无法读取', '检查运行编号、访问权限和连接；未读取到记录不代表 CI 失败。'),
    'invalid_target': ('验证目标无效', '检查目标文件中的仓库、提交、运行批次和测试配置。'),
    'verified': ('测试结果已核实', '通过与跳过分别统计。'),
}

def diagnose(out):
    """Preserve status and exit-code compatibility; add a user-facing outcome."""
    reason = out.get('reason', '')
    if out['status'] == 'verified':
        outcome = 'verified'
    elif reason in {'run_attempt_not_successful', 'job_not_successful', 'test_step_not_successful'}:
        outcome = 'ci_failed' if out.get('github_status') == 'completed' and out.get('github_conclusion') == 'failure' else 'ci_not_completed'
    elif reason in {'job_log_unavailable', 'github_cli_job_log_unavailable', 'job_log_timeout', 'job_log_unusable'}:
        outcome = 'logs_unavailable'
    elif reason == 'malformed_target':
        outcome = 'invalid_target'
    elif reason.startswith('github_') or reason == 'unsupported_github_cli_route':
        outcome = 'github_unavailable'
    else:
        outcome = 'evidence_mismatch'
    label, next_action = DIAGNOSES[outcome]
    http = out.get('http')
    subject = 'GitHub 作业日志' if outcome == 'logs_unavailable' else 'GitHub 记录'
    detail = {
        401: ('authentication_required', f'{subject}需要重新认证（401）', '检查本机 GitHub CLI 登录；没有可核实的测试计数。'),
        403: ('access_denied_or_limited', f'{subject}访问被拒或受限（403）', '检查 Actions 读取权限和 API 限制，不要把它当作 CI 失败。'),
        404: ('not_found_or_hidden', f'{subject}不存在或当前账号不可见（404）', '核对指定运行批次及访问权限；不会改用其他批次。'),
        429: ('rate_limited', f'{subject}请求被限流（429）', '等限制解除后再读同一条记录；无需重跑 CI。'),
    }.get(http)
    if type(http) is int and 500 <= http <= 599:
        detail = ('server_error', f'{subject}服务暂不可用（{http}）', '稍后重试同一条只读请求；无需重跑 CI。')
    if reason in {'github_cli_timeout', 'job_log_timeout'}:
        detail = ('timeout', f'{subject}读取超时', '检查连接后重试同一条记录；不会自动重跑 CI。')
    if detail:
        kind, label, next_action = detail
        out = dict(out, read_failure=kind)
    return dict(out, outcome=outcome, message=label, next_action=next_action)

def human(out):
    lines = [out['message']]
    if out['outcome'] == 'verified':
        lines.append(f"通过 {out['passed']} 项，跳过 {out['skipped']} 项。")
    if out.get('source'):
        lines.append(out['source'])
    if out['outcome'] != 'verified':
        lines.append(out['next_action'])
    return '\n'.join(lines)

def valid_target(target):
    """Validate the full local input before starting GitHub CLI authentication."""
    if not isinstance(target,dict):
        return False
    repo, sha = target.get('repo'), target.get('sha')
    return (
        all(isinstance(target.get(k),str) and target[k].strip() for k in ('job','step','command'))
        and target.get('format') in ('pytest','vitest','tap')
        and isinstance(repo,str)
        and re.fullmatch(r'[A-Za-z0-9_-][A-Za-z0-9_.-]*/[A-Za-z0-9_-][A-Za-z0-9_.-]*',repo) is not None
        and all(type(target.get(k)) is int and 0 < target[k] <= (1 << 64) - 1 for k in ('run','attempt'))
        and isinstance(sha,str)
        and re.fullmatch(r'[a-f0-9]{40}',sha) is not None
    )

def collect(target, fetch):
    """Check one exact GitHub Actions attempt and its test log."""
    if not valid_target(target):
        return hold('malformed_target')
    repo=target['repo']; rid=target['run']; attempt=target['attempt']; sha=target['sha']
    prefix=f'/repos/{repo}/actions'
    base=f'{prefix}/runs/{rid}'
    pin=f'{base}/attempts/{attempt}'
    run=fetch(pin)
    if (run.get('id'),run.get('run_attempt'),run.get('head_sha'))!=(rid,attempt,sha):
        return hold('wrong_run_attempt_or_commit')
    if run.get('jobs_url')!=API+pin+'/jobs':
        return hold('wrong_attempt_jobs_url')
    if run.get('status')!='completed' or run.get('conclusion')!='success':
        return hold('run_attempt_not_successful', run=rid, attempt=attempt, github_status=run.get('status'),
                    github_conclusion=run.get('conclusion'), scope='run',
                    source=f'https://github.com/{repo}/actions/runs/{rid}/attempts/{attempt}')
    jobs=[]
    for page in range(1,11):
        data=fetch(f'{pin}/jobs?per_page=100'+('' if page==1 else f'&page={page}'))
        if page==1: total=data.get('total_count')
        group=data.get('jobs')
        if type(total) is not int or data.get('total_count')!=total or not isinstance(group,list):
            return hold('attempt_jobs_incomplete')
        jobs.extend(group)
        if len(jobs)>=total:break
        if not group:return hold('attempt_jobs_incomplete')
    ids=[x.get('id') for x in jobs]
    if len(jobs)!=total or any(type(i) is not int or i<=0 for i in ids) or len(set(ids))!=len(ids):
        return hold('attempt_jobs_incomplete')
    same=[x for x in jobs if x.get('name')==target['job']]
    if len(same)!=1:return hold('job_missing_or_ambiguous')
    job=same[0]; jid=job['id']
    if (job.get('run_id'),job.get('run_attempt'),job.get('head_sha'),job.get('url'))!=(rid,attempt,sha,API+f'{prefix}/jobs/{jid}'):
        return hold('job_not_bound_to_attempt')
    if job.get('status')!='completed' or job.get('conclusion')!='success':
        return hold('job_not_successful', run=rid, attempt=attempt, job=jid, github_status=job.get('status'),
                    github_conclusion=job.get('conclusion'), scope='job',
                    source=f'https://github.com/{repo}/actions/runs/{rid}/job/{jid}')
    steps=[x for x in job.get('steps',[]) if x.get('name')==target['step']]
    if len(steps)!=1:
        return hold('test_step_missing_or_ambiguous')
    if steps[0].get('status')!='completed' or steps[0].get('conclusion')!='success':
        return hold('test_step_not_successful', run=rid, attempt=attempt, job=jid, github_status=steps[0].get('status'),
                    github_conclusion=steps[0].get('conclusion'), scope='step',
                    source=f'https://github.com/{repo}/actions/runs/{rid}/job/{jid}')
    log_ref=dict(run=rid,attempt=attempt,job=jid,source=f'https://github.com/{repo}/actions/runs/{rid}/job/{jid}')
    try:
        logs=fetch(f'{prefix}/jobs/{jid}/logs',log=True)
    except urllib.error.HTTPError as e:
        return hold('job_log_unavailable',http=e.code,**log_ref)
    except (TimeoutError, subprocess.TimeoutExpired):
        return hold('job_log_timeout',**log_ref)
    except GhUnavailable as e:
        if str(e) == 'response_too_large':
            return hold('job_log_unusable',**log_ref)
        if str(e) != 'github_cli_job_log_unavailable':
            raise
        if e.http is not None:
            log_ref['http']=e.http
        return hold(str(e),**log_ref)
    except (OSError, ValueError):
        return hold('job_log_unusable',**log_ref)
    found_sha, lines=excerpt(logs,repo,target['command'])
    receipt=dict(repo=repo,run={**run,'jobs_url':API+base+'/jobs','head_sha_from_lookup':sha},
                 job=job,step=steps[0],log=dict(job_id=jid,checkout_repo=repo if found_sha else None,
                 checkout_sha=found_sha,command=target['command'],lines=lines))
    out=verify(target,receipt)
    return dict(out,attempt=attempt)

def main(argv=None):
    p=argparse.ArgumentParser(prog='aria-code ci-check',description=__doc__)
    p.add_argument('--target',required=True)
    p.add_argument('--text',action='store_true',help='Show a short human-readable diagnosis instead of JSON')
    a=p.parse_args(argv)
    try:
        try:
            target=read(a.target)
        except (OSError,ValueError,RecursionError):
            target=None
        if not valid_target(target):
            out=hold('malformed_target')
        else:
            out=collect(target, Gh())
    except GhUnavailable as e:
        out=hold(str(e),**({'http': e.http} if e.http is not None else {}))
    except subprocess.TimeoutExpired:
        out=hold('github_cli_timeout')
    except urllib.error.HTTPError as e:
        out=hold('github_http_error',http=e.code)
    except (OSError,ValueError,TypeError,AttributeError,KeyError):
        out=hold('github_or_target_unavailable')
    out=diagnose(out)
    print(human(out) if a.text else json.dumps(out,ensure_ascii=False))
    raise SystemExit(0 if out['status']=='verified' else 3)
