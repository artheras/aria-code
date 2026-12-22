"""Validate GitHub Actions test evidence against an explicit target."""
import json
import re
from pathlib import Path

def counts(kind, lines):
    if not isinstance(lines, list) or len(lines) > 20 or not all(
        isinstance(x, str) and len(x) <= 512 for x in lines
    ):
        return None
    if kind == 'pytest':
        findings = [m for x in lines if (m := re.fullmatch(
            r'(\d+) passed(?:, (\d+) skipped)?(?:, \d+ subtests passed)? in [0-9.]+s(?: \([0-9:]+\))?', x
        ))]
        if len(lines) == len(findings) == 1:
            return int(findings[0][1]), int(findings[0][2] or 0)
    if kind == 'vitest':
        findings = [m for x in lines if (m := re.fullmatch(
            r'\s*Tests\s+(\d+) passed(?:\s*\|\s*(\d+) skipped)?\s*\((\d+)\)\s*', x
        ))]
        if len(lines) == len(findings) == 1:
            p, s, total = (int(v or 0) for v in findings[0].groups())
            if p + s == total:
                return p, s
    if kind == 'tap':
        stats = {}
        for x in lines:
            m = re.fullmatch(r'# (tests|pass|fail|skipped) (\d+)', x)
            if not m or m[1] in stats:
                return None
            stats[m[1]] = int(m[2])
        if set(stats) == {'tests','pass','fail','skipped'} and stats['fail'] == 0:
            if stats['tests'] == stats['pass'] + stats['skipped']:
                return stats['pass'], stats['skipped']
    return None

def verify(target, receipt):
    def hold(reason):
        return dict(status='unverified', reason=reason, passed=None, skipped=None)
    if not isinstance(target, dict) or not isinstance(receipt, dict):
        return hold('malformed_envelope')
    if not all(isinstance(target.get(k), str) and target[k] for k in
               ('repo','sha','job','step','format','command')) or type(target.get('run')) is not int:
        return hold('malformed_target')
    if not re.fullmatch(r'[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+', target['repo']) or not re.fullmatch(r'[a-f0-9]{40}', target['sha']):
        return hold('malformed_target')
    r,j,s,l = (receipt.get(k) for k in ('run','job','step','log'))
    if not all(isinstance(x,dict) for x in (r,j,l)):
        return hold('malformed_envelope')
    repo, sha, rid = (target[k] for k in ('repo','sha','run'))
    if receipt.get('repo') != repo or r.get('jobs_url') != f'https://api.github.com/repos/{repo}/actions/runs/{rid}/jobs':
        return hold('wrong_repository_or_run')
    if r.get('id') != rid or j.get('run_id') != rid or r.get('head_sha_from_lookup') != sha:
        return hold('wrong_run_or_commit')
    if j.get('name') != target['job'] or type(j.get('id')) is not int or l.get('job_id') != j['id']:
        return hold('wrong_job')
    if any(x.get('status') != 'completed' or x.get('conclusion') != 'success' for x in (r,j)):
        return hold('run_or_job_not_successful')
    if not isinstance(s,dict) or s.get('name') != target['step'] or s.get('status') != 'completed' or s.get('conclusion') != 'success':
        return hold('test_step_not_successful')
    if l.get('checkout_repo') != repo or l.get('checkout_sha') != sha or l.get('command') != target['command']:
        return hold('wrong_checkout_or_command')
    c=counts(target['format'],l.get('lines'))
    if not c or c[0] <= 0:
        return hold('test_counts_not_verified')
    return dict(status='verified',repo=repo,commit=sha,run=rid,job=j['id'],step=s['name'],
                passed=c[0],skipped=c[1],source=f'https://github.com/{repo}/actions/runs/{rid}/job/{j["id"]}')

def read(p):
    with Path(p).open('rb') as f:
        raw=f.read(65537)
    if len(raw)>65536:
        raise ValueError('oversize receipt')
    return json.loads(raw)
