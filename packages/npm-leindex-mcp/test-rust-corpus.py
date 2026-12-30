import copy,hashlib,importlib.util,io,json,tarfile,tempfile,unittest
from pathlib import Path
base=Path(__file__).resolve().parent
sp=importlib.util.spec_from_file_location("verify",base/"materialize-reviewed-source-candidates.py");m=importlib.util.module_from_spec(sp);sp.loader.exec_module(m)
class Corpus(unittest.TestCase):
 def setUp(self):
  self.temp=tempfile.TemporaryDirectory(dir=base.parent);self.root=Path(self.temp.name)
  self.archives=self.root/'archives';self.archives.mkdir()
  self.supp=self.root/'supp';self.supp.mkdir()
  self.license=b'Synthetic fixture license content, not an authoritative license.\n'
  self.stem='fixture-0.1.0';self.arc=self.archives/(self.stem+'.crate')
  meta=b'[package]\nname="fixture"\nversion="0.1.0"\nlicense="MIT OR Apache-2.0"\n'
  vcs=b'{"git":{"sha1":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"path_in_vcs":""}'
  with tarfile.open(self.arc,'w:gz') as out:
   for name,data in [('Cargo.toml',meta),('.cargo_vcs_info.json',vcs),('LICENSE-A',self.license)]:
    member=tarfile.TarInfo(self.stem+'/'+name);member.size=len(data);out.addfile(member,io.BytesIO(data))
  self.h=hashlib.sha256(self.arc.read_bytes()).hexdigest();self.lock=self.root/'Cargo.lock'
  self.lock.write_text(f'[[package]]\nname="fixture"\nversion="0.1.0"\nsource="registry+https://github.com/rust-lang/crates.io-index"\nchecksum="{self.h}"\n')
  self.compiler=self.root/'compiler.json';self.compiler.write_text(json.dumps([{'target':'linux-x64','compiler_identities':['fixture@0.1.0','leindex@2.2.1']}]))
  self.inventory=self.root/'inventory.json'
  self.data=[{'name':'fixture','version':'0.1.0','sha256':self.h,'source':'registry+https://github.com/rust-lang/crates.io-index','targets':['linux-x64'],'status':'source-verified-unreviewed','archive_bytes':self.arc.stat().st_size,'license_expression_declared':'MIT OR Apache-2.0','license_file_declared':None,'notice_candidates':{'LICENSE-A':m.metrics(self.license)}}]
  self.ext=self.root/'up.json';self.ext.write_text('[]')
  self.dest=self.root/'out'
 def tearDown(self):self.temp.cleanup()
 def run_stage(self,data=None):
  self.inventory.write_text(json.dumps(self.data if data is None else data))
  return m.check_and_materialize(self.lock,self.compiler,self.inventory,self.archives,self.supp,self.ext,self.dest)
 def fail(self,pattern,data=None):
  with self.assertRaisesRegex(ValueError,pattern):self.run_stage(data)
  self.assertFalse(self.dest.exists())
 def test_valid_retains_unreviewed_status(self):
  r=self.run_stage()
  self.assertEqual(r['review_status'],'UNREVIEWED_DO_NOT_PACKAGE')
  self.assertEqual((self.dest/self.stem/'registry/LICENSE-A').read_bytes(),self.license)
 def test_missing_observed_identity(self):self.fail('exactly cover',[])
 def test_wrong_targets(self):
  p=copy.deepcopy(self.data);p[0]['targets']=['win32-x64'];self.fail('source identity or target mismatch',p)
 def test_wrong_license_declaration(self):
  p=copy.deepcopy(self.data);p[0]['license_expression_declared']='MIT';self.fail('license declaration mismatch',p)
 def test_wrong_notice_digest(self):
  p=copy.deepcopy(self.data);p[0]['notice_candidates']['LICENSE-A']['sha256']='0'*64;self.fail('notice member digest mismatch',p)
 def test_corrupt_source_archive(self):
  self.arc.write_bytes(self.arc.read_bytes()+b'changed')
  self.fail('archive SHA/size mismatch')
 def test_unsafe_member_destination(self):
  p=copy.deepcopy(self.data);p[0]['notice_candidates']['../../escape']=m.metrics(self.license);self.fail('unsafe source member',p)
 def test_supplemental_wrong_vcs_identity(self):
  p=copy.deepcopy(self.data);self.ext.write_text(json.dumps([{'name':'fixture','version':'0.1.0','commit':'b'*40}]))
  self.fail('supplemental source commit mismatch',p)
if __name__=='__main__':unittest.main(verbosity=2)
