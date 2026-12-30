"""QA-only ORT child admission, error propagation and cleanup controls."""
import importlib.util,os,subprocess,sys,tempfile,unittest
from pathlib import Path
from unittest.mock import patch

spec=importlib.util.spec_from_file_location('qualify',Path(__file__).resolve().with_name('qualify-native-packs.py'))
m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)

class Probe(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix='li probe é ')
        self.root=Path(self.tmp.name).resolve()
        self.ort=self.root/'not a native library.bin'
        self.ort.write_bytes(b'Inert, not a native library.')
        self.sha=m.digest(self.ort)
        self.env={k:v for k,v in os.environ.items() if k.upper() in ('SYSTEMROOT','WINDIR','COMSPEC','PATHEXT','SYSTEMDRIVE','OS')}
        self.run=m.run

    def tearDown(self):self.tmp.cleanup()

    def check(self):return m.check_ort(self.ort,self.sha,self.root,self.env)

    def fake_child(self,code):
        # Deliberately substitute an inert child to test only parent result
        # validation. A zero exit alone must never be a positive ORT receipt.
        def run(argv,cwd,env,timeout):
            self.assertEqual(argv,[sys.executable,'-I','-S','-B','-X','utf8','-c',m.ORT_PROBE_CODE,self.ort,self.sha])
            self.assertEqual(cwd,self.root);self.assertEqual(env,self.env);self.assertEqual(timeout,30)
            return self.run([*argv[:7],code,*argv[8:]],cwd,env,timeout)
        return run

    def test_mock_valid_receipt_preserves_exact_path_digest_and_scope(self):
        with patch.object(m,'run',side_effect=self.fake_child("import sys;print(sys.argv[2])")) as run:
            self.assertEqual(self.check(),{'sha256':self.sha,'OrtGetApiBase':True,'gpuWorkloadProven':False})
            run.assert_called_once()
        self.assertIn('ctypes.CDLL(str(ort))',m.ORT_PROBE_CODE)
        self.assertIn('if not fn()',m.ORT_PROBE_CODE)

    def test_wrong_digest_refuses_before_spawn(self):
        self.ort.write_bytes(b'Changed')
        with patch.object(m,'run') as run:
            with self.assertRaisesRegex(ValueError,'SHA-256 mismatch before probe'):self.check()
            run.assert_not_called()

    def test_missing_file_refuses_before_spawn(self):
        self.ort.unlink()
        with patch.object(m,'run') as run:
            with self.assertRaises(FileNotFoundError):self.check()
            run.assert_not_called()

    def test_actual_child_bad_library_propagates_loader_failure(self):
        with self.assertRaisesRegex(ValueError,'ORT probe failed'):self.check()
        self.assertTrue(self.ort.is_file())

    def test_mock_nonzero_with_valid_receipt_is_not_success(self):
        code="import sys;print(sys.argv[2]);print('fixture simulated null symbol — démo',file=sys.stderr);sys.exit(7)"
        with patch.object(m,'run',side_effect=self.fake_child(code)):
            with self.assertRaisesRegex(ValueError,'fixture simulated null symbol — démo'):self.check()

    def test_mock_success_with_extra_stdout_is_not_success(self):
        with patch.object(m,'run',side_effect=self.fake_child("import sys;print(sys.argv[2]);print('extra')")):
            with self.assertRaisesRegex(ValueError,'invalid receipt'):self.check()

    def test_mock_child_cannot_hide_post_probe_change(self):
        code="from pathlib import Path;import sys;Path(sys.argv[1]).write_bytes(b'Changed');print(sys.argv[2])"
        with patch.object(m,'run',side_effect=self.fake_child(code)):
            with self.assertRaisesRegex(ValueError,'SHA-256 mismatch after probe'):self.check()

    def test_timeout_reaps_only_spawned_child(self):
        actual_popen=subprocess.Popen;children=[]
        def track(*args,**kwargs):
            child=actual_popen(*args,**kwargs);children.append(child);return child
        def run(argv,cwd,env,timeout):
            self.assertEqual(timeout,30)
            return self.run([*argv[:7],"import time;time.sleep(20)",*argv[8:]],cwd,env,.1)
        with patch.object(m,'run',side_effect=run),patch.object(subprocess,'Popen',side_effect=track):
            with self.assertRaises(subprocess.TimeoutExpired):self.check()
        self.assertEqual(len(children),1)
        self.assertIsNotNone(children[0].poll())
        self.assertTrue(self.ort.is_file())

if __name__=='__main__':unittest.main(verbosity=2)
