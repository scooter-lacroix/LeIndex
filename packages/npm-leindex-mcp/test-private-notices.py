import copy,importlib.util,json,os,tempfile,unittest
from pathlib import Path
P=Path(__file__).resolve().parent;D=Path(os.environ.get('LEINDEX_PRIVATE_INPUTS','.' )).resolve()
s=importlib.util.spec_from_file_location('stage',P/'stage-ort-notices.py');module=importlib.util.module_from_spec(s);s.loader.exec_module(module)
spec=json.loads((P/'ort-notice-lock.json').read_text())
native=P/'native-lock.json'
license=D/'native-root/LICENSE';wheels=D/'wheels'
@unittest.skipUnless(os.environ.get('LEINDEX_PRIVATE_INPUTS'),'explicit verified private input directory required')
class TestStage(unittest.TestCase):
 def stage(self,tmp,**kw):return module.stage(kw.get('spec',spec),kw.get('wheels',wheels),kw.get('native',native),kw.get('license',license),kw.get('output',tmp/'result'))
 def test_every_target_verbatim(self):
  with tempfile.TemporaryDirectory() as work:
   tmp=Path(work);receipt=self.stage(tmp);result=tmp/'result'
   self.assertEqual(sum(len(x) for x in receipt['targets'].values()),13)
   for target,files in receipt['targets'].items():
    for rel,m in files.items():self.assertEqual(module.digest(result/target/rel),m)
   self.assertNotEqual(receipt['targets']['win32-x64']['licenses/onnxruntime/ThirdPartyNotices.txt']['sha256'],receipt['targets']['linux-x64']['licenses/onnxruntime/ThirdPartyNotices.txt']['sha256'])
 def test_native_lock_mismatch_no_output(self):
  with tempfile.TemporaryDirectory() as work:
   tmp=Path(work);alt=tmp/'lock.json';alt.write_bytes(native.read_bytes()+b'\n')
   with self.assertRaisesRegex(ValueError,'wrapper native pin') :self.stage(tmp,native=alt)
   self.assertFalse((tmp/'result').exists())
 def test_root_license_mismatch_no_output(self):
  with tempfile.TemporaryDirectory() as work:
   tmp=Path(work);alt=tmp/'LICENSE';alt.write_bytes(license.read_bytes()+b'\n')
   with self.assertRaisesRegex(ValueError,'root LICENSE'):self.stage(tmp,license=alt)
   self.assertFalse((tmp/'result').exists())
 def test_wheel_corrupt_or_wrong_identity_no_output(self):
  with tempfile.TemporaryDirectory() as work:
   tmp=Path(work);q=tmp/'wheels';q.mkdir()
   target=spec['targets']['linux-x64']['wheel']['filename']
   for f in wheels.glob('*.whl'):
    if f.name==target:
     b=bytearray(f.read_bytes());b[len(b)//2]^=1;(q/f.name).write_bytes(b)
    else:(q/f.name).symlink_to(f)
   with self.assertRaisesRegex(ValueError,'wheel SHA/size mismatch'):self.stage(tmp,wheels=q)
   self.assertFalse((tmp/'result').exists())
 def test_notice_pin_corruption_no_output(self):
  with tempfile.TemporaryDirectory() as work:
   tmp=Path(work);alt=copy.deepcopy(spec)
   alt['targets']['win32-x64']['notice_files']['onnxruntime/ThirdPartyNotices.txt']['sha256']='0'*64
   with self.assertRaisesRegex(ValueError,'wheel notice byte mismatch'):self.stage(tmp,spec=alt)
   self.assertFalse((tmp/'result').exists())
 def test_missing_migraphx_declared_license_no_output(self):
  with tempfile.TemporaryDirectory() as work:
   tmp=Path(work);alt=copy.deepcopy(spec);del alt['targets']['linux-x64']['notice_files']['onnxruntime_migraphx-1.25.0.dist-info/LICENSE.txt']
   with self.assertRaisesRegex(ValueError,'AMD wheel-specific License-File'):self.stage(tmp,spec=alt)
   self.assertFalse((tmp/'result').exists())
 def test_unsafe_destination_no_output(self):
  with tempfile.TemporaryDirectory() as work:
   tmp=Path(work);alt=copy.deepcopy(spec);alt['targets']['linux-x64']['notice_files']['onnxruntime/LICENSE']['destination']='licenses/../../escape'
   with self.assertRaisesRegex(ValueError,'invalid notice destination'):self.stage(tmp,spec=alt)
   self.assertFalse((tmp/'result').exists());self.assertFalse((tmp/'escape').exists())
 def test_existing_output_not_modified(self):
  with tempfile.TemporaryDirectory() as work:
   tmp=Path(work);dest=tmp/'result';dest.mkdir();sentinel=dest/'old';sentinel.write_bytes(b'retained fixture')
   with self.assertRaisesRegex(ValueError,'new path'):self.stage(tmp)
   self.assertEqual(list(dest.iterdir()),[sentinel]);self.assertEqual(sentinel.read_bytes(),b'retained fixture')
def load_module(filename):
 spec=importlib.util.spec_from_file_location(filename,P/filename);obj=importlib.util.module_from_spec(spec);spec.loader.exec_module(obj);return obj

class TestPublicationGate(unittest.TestCase):
 def test_full_observed_manifest_refuses_publication(self):
  gate=load_module('notice-gate.py');review=P/'rust-notice-review.json'
  self.assertEqual(gate.read_review(review)['observedRegistrySources'],429)
  self.assertFalse(gate.read_review(review)['publicationPermitted'])
  self.assertTrue(json.loads((P/'package.json').read_text())['private'])
  with self.assertRaisesRegex(ValueError,'Refusing publication'):gate.require_publication_ready(review)
 def test_missing_or_fabricated_review_rejected(self):
  gate=load_module('notice-gate.py');review=json.loads((P/'rust-notice-review.json').read_text())
  with tempfile.TemporaryDirectory() as d:
   p=Path(d)/'review.json';missing=copy.deepcopy(review);missing['sources'].pop();p.write_text(json.dumps(missing))
   with self.assertRaisesRegex(ValueError,'429'):gate.read_review(p)
   fake=copy.deepcopy(review);fake['status']='APPROVED';p.write_text(json.dumps(fake))
   with self.assertRaisesRegex(ValueError,'no approved'):gate.read_review(p)
 def test_stage_requires_notices_and_refuses_publication_before_writes(self):
  stage=load_module('stage-native-packs.py')
  with tempfile.TemporaryDirectory() as d:
   p=Path(d);out=p/'result'
   with self.assertRaisesRegex(ValueError,'requires exact wheel notices'):stage.stage(p,out)
   self.assertFalse(out.exists())
   with self.assertRaisesRegex(ValueError,'Refusing publication'):stage.stage(p,out,require_publication_ready=True)
   self.assertFalse(out.exists())
 def test_text_packset_comparison_rejects_actual_member_change(self):
  comparator=load_module('compare-private-packsets.py')
  p={'schema':'test','sourceRevision':'a'*40,'sourcePatchSha256':None,'nativeVersion':'2.2.1','packageVersion':'2.2.2-rc.0','npm':'12.2.3','publicationPermitted':False,'packs':{'wrapper':{'filename':'w.tgz','packageName':'@leindex/mcp','packageVersion':'2.2.2-rc.0','sha256':'a'*64,'members':{'LICENSE':{'bytes':10,'sha256':'f'*64}}}}}
  q=copy.deepcopy(p);q['packs']['wrapper']['sha256']='b'*64
  self.assertTrue(comparator.compare(p,q)['packs']['wrapper']['exactMemberBytesEqual'])
  self.assertFalse(comparator.compare(p,q)['packs']['wrapper']['archiveBytesEqualByHash'])
  q['packs']['wrapper']['members']['LICENSE']['bytes']=11
  with self.assertRaisesRegex(ValueError,'member identity differs'):comparator.compare(p,q)
if __name__=='__main__':unittest.main(verbosity=2)
