import copy,json,sys,unittest,urllib.error
from pathlib import Path
ROOT=Path(__file__).parent
from aria_code.apps.cli._ci_github import collect, API
from aria_code.apps.cli import _ci_github as ci_module
import contextlib, io, subprocess
from unittest.mock import patch
T=json.loads((ROOT/'fixtures/ci_check/target.json').read_bytes())
R=T['run']; J=151455557452; S=T['sha']; BASE='/repos/Cinsoul/Orbfolk/actions'
P=f'{BASE}/runs/{R}/attempts/1'
LOG='\n'.join([
  'Syncing repository: Cinsoul/Orbfolk','[command]/usr/bin/git log -1 --format=%H',S,
  '##[group]Run npm test','# tests 242','# pass 242','# fail 0','# skipped 0',
  '##[group]Run npm run check'])
def scenario():
    return {P:dict(id=R,run_attempt=1,head_sha=S, status='completed',conclusion='success',jobs_url=API+P+'/jobs'),
       P+'/jobs?per_page=100':dict(total_count=1,jobs=[dict(id=J,run_id=R,run_attempt=1,head_sha=S,name='validate',
          url=API+f'{BASE}/jobs/{J}',status='completed',conclusion='success',steps=[
           dict(name='Run npm test',status='completed',conclusion='success')])]),
       f'{BASE}/jobs/{J}/logs':LOG}
class Attempt(unittest.TestCase):
    def evaluate(self,modify=None,target=None):
        d=scenario()
        if modify: modify(d)
        visited=[]
        def get(path,**options):
            visited.append(path)
            v=d[path]
            if isinstance(v,Exception):raise v
            return copy.deepcopy(v)
        return collect(T if target is None else target,get),visited
    def test_pinned(self):
        out,calls=self.evaluate()
        self.assertEqual((out['status'],out['attempt'],out['passed']),('verified',1,242))
        self.assertEqual(calls,[P,P+'/jobs?per_page=100',f'{BASE}/jobs/{J}/logs'])
    def test_bulk_failures(self):
        cases=[
          (P,'run_attempt',2,'wrong_run_attempt_or_commit'),
          (P,'head_sha','0'*40,'wrong_run_attempt_or_commit'),
          (P,'conclusion','cancelled','run_attempt_not_successful'),
          (P,'jobs_url',API+P.replace('/attempts/1','')+'/jobs','wrong_attempt_jobs_url'),
          (P+'/jobs?per_page=100','total_count',0,'attempt_jobs_incomplete')]
        for path,key,value,reason in cases:
            with self.subTest(reason=reason):
                out,calls=self.evaluate(lambda d:d[path].update({key:value}))
                self.assertEqual(out['reason'],reason)
                self.assertFalse(any(x.endswith('/logs') for x in calls))
    def test_latest_job_does_not_replace_historical_attempt(self):
        def mod(d):d[P+'/jobs?per_page=100']['jobs'][0].update(run_attempt=2)
        out,calls=self.evaluate(mod)
        self.assertEqual(out['reason'],'job_not_bound_to_attempt')
        self.assertFalse(any(x.endswith('/logs') for x in calls))
    def test_log_missing_does_not_use_green_badge(self):
        path=f'{BASE}/jobs/{J}/logs'
        out,_=self.evaluate(lambda d:d.update({path:urllib.error.HTTPError(path,403,'no permission',{},None)}))
        self.assertEqual((out['reason'],out['http']),('job_log_unavailable',403))
    def test_command_and_counts_belong_to_selected_checkout(self):
        path=f'{BASE}/jobs/{J}/logs'
        other='Syncing repository: example/companion\n'
        cases=[
          (LOG.replace('##[group]Run npm test',other+'##[group]Run npm test'),
           'wrong_checkout_or_command'),
          (LOG.replace('# tests 242',other+'# tests 242'),
           'test_counts_not_verified'),
        ]
        for log,reason in cases:
            with self.subTest(reason=reason):
                row,_=self.evaluate(lambda d:d.update({path:log}))
                self.assertEqual((row['status'],row['reason'],row['passed']),
                                 ('unverified',reason,None))
        later=LOG+'\n'+other
        row,_=self.evaluate(lambda d:d.update({path:later}))
        self.assertEqual((row['status'],row['passed']),('verified',242))

    def test_nested_checkout_needs_workspace_proof(self):
        path=f'{BASE}/jobs/{J}/logs'
        root='/home/runner/work/repo/repo'
        cmd=ci_module.WORKSPACE_PYTEST+' -q'
        log='\n'.join([
            'Syncing repository: '+T['repo'],f"Working directory is '{root}'",
            '[command]/usr/bin/git log -1 --format=%H',S,
            'Syncing repository: example/companion',f"Working directory is '{root}/vendor/dep'",
            '##[group]Run '+cmd,'##[endgroup]',root,
            '586 passed, 315 skipped, 282 subtests passed in 120.81s (0:02:00)',
        ])
        target=dict(T,command=cmd,format='pytest')
        out,_=self.evaluate(lambda d:d.update({path:log}),target)
        self.assertEqual((out['status'],out['passed'],out['skipped']),('verified',586,315))
        for bad in (
            log.replace(root+'/vendor/dep',root),
            log.replace(root+'/vendor/dep',root+'-other/dep'),
            log.replace('vendor/dep','vendor/../dep'),
            log.replace(f'\n{root}\n',f'\n{root}/vendor/dep\n'),
            log.replace(f'\n{root}\n','\n'),
            log.replace(S,'0'*40),
            log.replace('example/companion',T['repo']),
            log.replace('##[endgroup]','##[group]Run other'),
        ):
            with self.subTest(bad=bad):
                row,_=self.evaluate(lambda d:d.update({path:bad}),target)
                self.assertEqual((row['status'],row['passed']),('unverified',None))

    def test_partial_logs(self):
        path=f'{BASE}/jobs/{J}/logs'
        for log in [LOG.replace(S,'0'*40),LOG.replace('##[group]Run npm test','##[group]Run npm test extra'),
                    LOG.replace('# skipped 0',''),LOG+'\n##[group]Run npm test']:
            with self.subTest(log=log):
                out,_=self.evaluate(lambda d:d.update({path:log}))
                self.assertEqual(out['status'],'unverified')
class Gh(unittest.TestCase):
 def test_invalid_login_does_not_call_api(self):
  with patch.object(ci_module.shutil,'which',return_value='/bin/gh'),patch.object(ci_module.subprocess,'run',return_value=subprocess.CompletedProcess([],1)) as shell:
   with self.assertRaisesRegex(ci_module.GhUnavailable,'github_cli_auth_unavailable'):ci_module.Gh()
   self.assertEqual(shell.call_count,1)
   self.assertEqual(shell.call_args.args[0][1:],['auth','status','--hostname','github.com'])
 def test_gh_filters_stderr_and_preserves_http_code(self):
  def fake(argv,**kw):
   if argv[1]=='api':
    kw['stderr'].write(b"gh: Forbidden (HTTP 403)\n")
    return subprocess.CompletedProcess(argv,1)
   return subprocess.CompletedProcess(argv,0)
  with patch.object(ci_module.shutil,'which',return_value='/bin/gh'),patch.object(ci_module.subprocess,'run',side_effect=fake):
   with self.assertRaises(ci_module.GhUnavailable) as err:
    ci_module.Gh()('/repos/Cinsoul/Orbfolk/actions/jobs/151455557452/logs',log=True)
   self.assertEqual(err.exception.http,403)
   self.assertNotIn('Forbidden',str(err.exception))

 def test_reads_with_get_and_no_explicit_token(self):
  def fake(argv,**kw):
   if argv[1]=='api':kw['stdout'].write(b'{"id":123}')
   return subprocess.CompletedProcess(argv,0)
  with patch.object(ci_module.shutil,'which',return_value='/bin/gh'),patch.object(ci_module.subprocess,'run',side_effect=fake) as shell:
   g=ci_module.Gh()
   self.assertEqual(g('/repos/Cinsoul/Orbfolk/actions/runs/49231272312/attempts/1'),{'id':123})
   self.assertEqual(shell.call_args.args[0][1:6],['api','--hostname','github.com','--method','GET'])
   with self.assertRaisesRegex(ci_module.GhUnavailable,'unsupported_github_cli_route'):
    g('/repos/Cinsoul/Orbfolk/actions/runs/49231272312/rerun')
   self.assertEqual(shell.call_count,2)
class Diagnostics(unittest.TestCase):
    def outcome(self, change=None, target=None):
        row, calls = Attempt().evaluate(change, target)
        return ci_module.diagnose(row), calls

    def test_verified_preserves_counts_and_exit_contract(self):
        row, _ = self.outcome()
        self.assertEqual((row['status'], row['outcome'], row['passed'], row['skipped']),
                         ('verified','verified',242,0))
        self.assertIn('通过 242 项，跳过 0 项',ci_module.human(row))

    def test_exact_run_failure(self):
        row, calls = self.outcome(lambda d:d[P].update(conclusion='failure'))
        self.assertEqual((row['outcome'],row['scope'],row['passed']),('ci_failed','run',None))
        self.assertEqual(calls,[P])
        self.assertIn('CI 已失败',ci_module.human(row))
        self.assertNotIn('通过',ci_module.human(row))

    def test_nonterminal_cancelled_and_neutral_not_failures(self):
        for status, conclusion in [('in_progress',None),('completed','cancelled'),('completed','neutral')]:
            row, _ = self.outcome(lambda d:d[P].update(status=status,conclusion=conclusion))
            self.assertEqual(row['outcome'],'ci_not_completed')

    def test_wrong_commit_cannot_borrow_failure(self):
        row, _ = self.outcome(lambda d:d[P].update(head_sha='0'*40,conclusion='failure'))
        self.assertEqual(row['outcome'],'evidence_mismatch')

    def test_job_and_step_failure_only_when_exact(self):
        for scope in ('job','step'):
            def change(d):
                job=d[P+'/jobs?per_page=100']['jobs'][0]
                (job if scope=='job' else job['steps'][0]).update(conclusion='failure')
            row, calls = self.outcome(change)
            self.assertEqual((row['outcome'],row['scope']),('ci_failed',scope))
            self.assertFalse(any(p.endswith('/logs') for p in calls))

    def test_missing_log_and_wrong_log_are_distinct(self):
        path=f'{BASE}/jobs/{J}/logs'
        for exc in (urllib.error.HTTPError(path,403,'',{},None),
                    ci_module.GhUnavailable('github_cli_job_log_unavailable'),TimeoutError()):
            row,_=self.outcome(lambda d:d.update({path:exc}))
            self.assertEqual(row['outcome'],'logs_unavailable')
            self.assertIsNone(row['passed'])
        row,_=self.outcome(lambda d:d.update({path:LOG.replace(T['sha'],'0'*40)}))
        self.assertEqual(row['outcome'],'evidence_mismatch')
        self.assertIsNone(row['passed'])

    def test_missing_attempt_is_not_failed_and_text_exit_3(self):
        argv=['--target','fixture','--text']
        stdout=io.StringIO()
        with patch.object(ci_module,'read',return_value=T),patch.object(
              ci_module,'Gh',side_effect=urllib.error.HTTPError(P,404,'',{},None)),contextlib.redirect_stdout(stdout):
            with self.assertRaises(SystemExit) as exc:
                ci_module.main(argv)
        self.assertEqual(exc.exception.code,3)
        self.assertIn('GitHub 记录不存在或当前账号不可见（404）',stdout.getvalue())

    def test_invalid_target_never_checks_gh_auth(self):
        cases = {
            'repo':'not-a-repository', 'sha':'not-a-commit', 'run':True,
            'attempt':0, 'step':'  ', 'job':None, 'command':'\t', 'format':'unknown',
        }
        for field,value in cases.items():
            with self.subTest(field=field):
                stdout=io.StringIO()
                with patch.object(ci_module,'read',return_value={**T,field:value}),patch.object(
                        ci_module,'Gh') as auth, contextlib.redirect_stdout(stdout):
                    with self.assertRaises(SystemExit) as exc:
                        ci_module.main(['--target','fixture'])
                auth.assert_not_called()
                self.assertEqual(exc.exception.code,3)
                row=json.loads(stdout.getvalue())
                self.assertEqual((row['outcome'],row['reason'],row['passed']),
                                 ('invalid_target','malformed_target',None))

    def test_unsigned_run_ids_match_native_range(self):
        self.assertTrue(ci_module.valid_target({**T,'run':(1 << 64)-1}))
        self.assertFalse(ci_module.valid_target({**T,'run':1 << 64}))

    def test_valid_target_still_checks_authentication(self):
        stdout=io.StringIO()
        with patch.object(ci_module,'read',return_value=T),patch.object(
                ci_module,'Gh',side_effect=ci_module.GhUnavailable('github_cli_auth_unavailable')) as auth,contextlib.redirect_stdout(stdout):
            with self.assertRaises(SystemExit) as exc:
                ci_module.main(['--target','fixture'])
        auth.assert_called_once_with()
        self.assertEqual(exc.exception.code,3)
        self.assertEqual(json.loads(stdout.getvalue())['outcome'],'github_unavailable')

    def test_json_status_compatibility(self):
        stdout=io.StringIO()
        with patch.object(ci_module,'read',return_value=T),patch.object(
              ci_module,'collect',return_value=ci_module.hold('wrong_run_attempt_or_commit')),patch.object(ci_module,'Gh'),contextlib.redirect_stdout(stdout):
            with self.assertRaises(SystemExit) as exc:
                ci_module.main(['--target','fixture'])
        self.assertEqual(exc.exception.code,3)
        row=json.loads(stdout.getvalue())
        self.assertEqual((row['status'],row['outcome'],row['reason']),
                         ('unverified','evidence_mismatch','wrong_run_attempt_or_commit'))


class HttpDiagnosis(unittest.TestCase):
    def test_cli_exit_diagnostic_is_bounded_and_unambiguous(self):
        self.assertEqual(ci_module.api_http_error(b"gh: Not Found (HTTP 404)\n"),404)
        self.assertIsNone(ci_module.api_http_error(b"untrusted stdout (HTTP 404)\n"))
        self.assertIsNone(ci_module.api_http_error(b"gh: A (HTTP 404)\ngh: B (HTTP 403)\n"))
        self.assertIsNone(ci_module.api_http_error(b"x"*16385))

    def test_reasons_never_invent_counts(self):
        for http, reason, expected_category, expected_outcome in [
            (404,'github_cli_read_failed','not_found_or_hidden','github_unavailable'),
            (403,'github_cli_job_log_unavailable','access_denied_or_limited','logs_unavailable'),
            (429,'github_cli_read_failed','rate_limited','github_unavailable'),
            (503,'github_cli_read_failed','server_error','github_unavailable'),
            (401,'github_cli_read_failed','authentication_required','github_unavailable'),
            (None,'job_log_timeout','timeout','logs_unavailable'),
        ]:
            row=ci_module.diagnose(ci_module.hold(reason,http=http))
            self.assertEqual((row['read_failure'],row['outcome'],row['passed'],row['skipped']),
                             (expected_category,expected_outcome,None,None))
