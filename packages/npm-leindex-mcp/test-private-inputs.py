"""Hermetic acquisition controls: no live HTTP requests or publisher bodies."""
import contextlib,datetime,email.message,email.utils,hashlib,importlib.util,io,json,tarfile,tempfile,traceback,unittest,urllib.error
from pathlib import Path
import http.client as http_client
from unittest.mock import patch,call

spec=importlib.util.spec_from_file_location('prepare',Path(__file__).resolve().with_name('prepare-private-inputs.py'))
m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
URL='https://publisher.invalid/exact'
SIGNED='https://redirect.invalid/object?signature=DO_NOT_PRINT_FIXTURE'
BODY=b'exact fixture bytes'

def sha(body):return hashlib.sha256(body).hexdigest()

def http(code,headers=()):
    h=email.message.Message()
    for k,v in headers:h[k]=v
    body=io.BytesIO(b'DO_NOT_PRINT_FIXTURE_RESPONSE')
    return urllib.error.HTTPError(SIGNED,code,'DO_NOT_PRINT_FIXTURE_REASON',h,body),body

class Delay(unittest.TestCase):
    def headers(self,*values):return http(503,[('Retry-After',v) for v in values])[0].headers
    def test_absent_delta_and_floor(self):
        for values,expected in [((),10),(('0',),5),(('2',),5),(('17',),17),(('30',),30)]:
            with self.subTest(values=values):self.assertEqual(m.transient_delay(self.headers(*values)),expected)
        self.assertEqual(m.transient_delay(None),10)
    def test_http_date(self):
        now=datetime.datetime(2026,1,2,3,4,5,tzinfo=datetime.timezone.utc)
        for seconds,expected in [(17,17),(30,30),(31,None),(-1,5)]:
            raw=email.utils.format_datetime(now+datetime.timedelta(seconds=seconds),usegmt=True)
            self.assertEqual(m.transient_delay(self.headers(raw),now),expected)
        # Round upward so clock fractions cannot shorten the publisher's delay.
        raw=email.utils.format_datetime(now+datetime.timedelta(seconds=17),usegmt=True)
        self.assertEqual(m.transient_delay(self.headers(raw),now-datetime.timedelta(milliseconds=10)),18)
    def test_invalid_duplicate_and_excessive_delay_refused(self):
        for values in [('31',),('99999999999999999999',),('-1',),('not a date',),('',),('5','6'),('Fri, 02 Jan 2026 03:04:05',),('Thu, 02 Jan 2026 03:04:05 GMT',),('Fri, 02 Jan 2026 03:04:05 GMT trailing',),('10\n',),('\u00a010',)]:
            with self.subTest(values=values):self.assertIsNone(m.transient_delay(self.headers(*values)))


    def test_actual_http_parser_only_sp_htab_are_valid_ows(self):
        def parse(raw):return http_client.parse_headers(io.BytesIO(raw))
        valid=[(b'Retry-After: \t10\t \r\n\r\n',10),(b'Retry-After:  17  \r\n\r\n',17),(b'Content-Type: text/plain\r\n\r\n',10),(b'\r\n',10)]
        for raw,expected in valid:
            with self.subTest(raw=raw):
                headers=parse(raw);self.assertEqual(headers.defects,[]);self.assertEqual(m.transient_delay(headers),expected)
        for control in (b'\v',b'\f',b'\x1f',b'\x00',b'\x7f'):
            for value in (control+b'10',b'10'+control,b'1'+control+b'0'):
                with self.subTest(value=value):self.assertIsNone(m.transient_delay(parse(b'Retry-After: '+value+b'\r\n\r\n')))
        for raw in (b'Retry-After: 10\r\n\t20\r\n\r\n',b'Retry-After: 10\r\nRetry-After: 20\r\n\r\n'):
            self.assertIsNone(m.transient_delay(parse(raw)))

    def test_actual_parser_defects_are_not_absent_retry_after(self):
        for raw in (b'Retry-After 60\r\n\r\n',b'Retry-After : 60\r\n\r\n',b' Retry-After: 60\r\n\r\n',b'Content-Type: text/plain\r\nMalformed field\r\n\r\n'):
            with self.subTest(raw=raw):
                headers=http_client.parse_headers(io.BytesIO(raw));self.assertTrue(headers.defects)
                self.assertEqual(headers.get_all('Retry-After',[]),[]);self.assertIsNone(m.transient_delay(headers))

class Get(unittest.TestCase):
    def setUp(self):self.tmp=tempfile.TemporaryDirectory();self.root=Path(self.tmp.name)
    def tearDown(self):self.tmp.cleanup()
    def test_one_delayed_retry_exact_url_closes_before_sleep_and_verifies(self):
        err,body=http(503,[('Retry-After','17')]);dest=self.root/'official.tgz';stderr=io.StringIO();budget=m.FetchBudget()
        def wait(seconds):self.assertEqual(seconds,17);self.assertTrue(body.closed);self.assertFalse(dest.exists())
        with patch.object(m.urllib.request,'urlopen',side_effect=[err,io.BytesIO(BODY)]) as request,patch.object(m.time,'sleep',side_effect=wait) as sleep,contextlib.redirect_stderr(stderr):
            m.get(URL,dest,sha(BODY),len(BODY),budget=budget)
        self.assertEqual(request.call_args_list,[call(URL,timeout=90),call(URL,timeout=90)])
        sleep.assert_called_once_with(17);self.assertFalse(budget.retry_available);self.assertEqual(dest.read_bytes(),BODY)
        self.assertIn('official.tgz',stderr.getvalue());self.assertIn('503',stderr.getvalue());self.assertNotIn('DO_NOT_PRINT',stderr.getvalue())
    def test_non503_never_retries_or_discloses_redirect(self):
        for code in (400,401,403,404,429,500,502,504):
            with self.subTest(code=code):
                err,body=http(code,[('Retry-After','10')]);dest=self.root/f'asset-{code}'
                with patch.object(m.urllib.request,'urlopen',side_effect=err) as request,patch.object(m.time,'sleep') as sleep:
                    with self.assertRaisesRegex(ValueError,f'HTTP {code}.*nontransient.*asset-{code}') as caught:m.get(URL,dest,sha(BODY))
                self.assertEqual(request.call_args_list,[call(URL,timeout=90)]);sleep.assert_not_called();self.assertTrue(body.closed);self.assertFalse(dest.exists())
                stack=''.join(traceback.format_exception(caught.exception));self.assertNotIn('DO_NOT_PRINT',stack);self.assertNotIn(SIGNED,stack)
    def test_invalid_or_long_header_refuses_without_body_or_wait(self):
        for value in ('31','nonsense','9999'):
            err,body=http(503,[('Retry-After',value)]);dest=self.root/'asset'
            with patch.object(m.urllib.request,'urlopen',side_effect=err) as request,patch.object(m.time,'sleep') as sleep:
                with self.assertRaisesRegex(ValueError,'Retry-After invalid or outside 30s bound.*asset'):m.get(URL,dest,sha(BODY))
            request.assert_called_once_with(URL,timeout=90);sleep.assert_not_called();self.assertTrue(body.closed);self.assertFalse(dest.exists())
    def test_actual_parser_malformed_header_never_waits_or_reissues_get(self):
        for raw in (b'Retry-After 60\r\n\r\n',b'Retry-After : 60\r\n\r\n',b'Retry-After: \v10\r\n\r\n',b'Retry-After: 10\x1f\r\n\r\n'):
            with self.subTest(raw=raw):
                headers=http_client.parse_headers(io.BytesIO(raw));body=io.BytesIO(b'DO_NOT_PRINT');err=urllib.error.HTTPError(SIGNED,503,'DO_NOT_PRINT',headers,body);dest=self.root/'asset'
                with patch.object(m.urllib.request,'urlopen',side_effect=err) as request,patch.object(m.time,'sleep') as sleep:
                    with self.assertRaisesRegex(ValueError,'Retry-After invalid or outside 30s bound.*asset'):m.get(URL,dest,sha(BODY))
                request.assert_called_once_with(URL,timeout=90);sleep.assert_not_called();self.assertTrue(body.closed);self.assertFalse(dest.exists())

    def test_repeated_503_uses_one_retry_then_refuses(self):
        a,ab=http(503);b,bb=http(503);dest=self.root/'wheel';log=io.StringIO()
        with patch.object(m.urllib.request,'urlopen',side_effect=[a,b]) as request,patch.object(m.time,'sleep') as sleep,contextlib.redirect_stderr(log):
            with self.assertRaisesRegex(ValueError,'503.*retry budget exhausted.*wheel'):m.get(URL,dest,sha(BODY))
        self.assertEqual(request.call_args_list,[call(URL,timeout=90),call(URL,timeout=90)]);sleep.assert_called_once_with(10)
        self.assertTrue(ab.closed and bb.closed);self.assertFalse(dest.exists());self.assertNotIn('DO_NOT_PRINT',log.getvalue())
    def test_transport_errors_and_partial_read_never_retry(self):
        dest=self.root/'partial'
        with patch.object(m.urllib.request,'urlopen',side_effect=urllib.error.URLError('inert transport failure')) as request,patch.object(m.time,'sleep') as sleep:
            with self.assertRaises(urllib.error.URLError):m.get(URL,dest,sha(BODY))
        request.assert_called_once_with(URL,timeout=90);sleep.assert_not_called();self.assertFalse(dest.exists())
        class Partial(io.BytesIO):
            def read(self,n=-1):
                if self.tell():raise OSError('inert partial stream failure')
                return super().read(3)
        stream=Partial(BODY)
        with patch.object(m.urllib.request,'urlopen',return_value=stream) as request,patch.object(m.time,'sleep') as sleep:
            with self.assertRaisesRegex(OSError,'partial stream'):m.get(URL,dest,sha(BODY))
        request.assert_called_once_with(URL,timeout=90);sleep.assert_not_called();self.assertTrue(stream.closed);self.assertEqual(dest.read_bytes(),BODY[:3])
    def test_recovered_response_wrong_digest_still_refuses(self):
        err,body=http(503);dest=self.root/'corrupt';stderr=io.StringIO()
        with patch.object(m.urllib.request,'urlopen',side_effect=[err,io.BytesIO(b'corrupt')]) as request,patch.object(m.time,'sleep') as sleep,contextlib.redirect_stderr(stderr):
            with self.assertRaisesRegex(ValueError,'checksum/size mismatch'):m.get(URL,dest,sha(BODY),len(BODY))
        self.assertEqual(request.call_args_list,[call(URL,timeout=90),call(URL,timeout=90)])
        sleep.assert_called_once_with(10);self.assertTrue(body.closed)
        self.assertEqual(dest.read_bytes(),b'corrupt') # only the disposable, unverified stage
    def test_integrity_size_sri_and_existing_path_stay_hard_refusals(self):
        for i,(digest,size,sri) in enumerate([('0'*64,len(BODY),None),(sha(BODY),len(BODY)+1,None),(sha(BODY),len(BODY),'sha512-invalid')]):
            dest=self.root/f'wrong-{i}'
            with patch.object(m.urllib.request,'urlopen',return_value=io.BytesIO(BODY)) as request,patch.object(m.time,'sleep') as sleep:
                with self.assertRaisesRegex(ValueError,'checksum/size mismatch'):m.get(URL,dest,digest,size,sri)
            request.assert_called_once_with(URL,timeout=90);sleep.assert_not_called()
        dest=self.root/'existing';dest.write_bytes(b'sentinel')
        with patch.object(m.urllib.request,'urlopen',return_value=io.BytesIO(BODY)) as request,patch.object(m.time,'sleep') as sleep:
            with self.assertRaises(FileExistsError):m.get(URL,dest,sha(BODY))
        request.assert_called_once_with(URL,timeout=90);sleep.assert_not_called();self.assertEqual(dest.read_bytes(),b'sentinel')

class Acquisition(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.root=Path(self.tmp.name);self.payloads={};self.spec=self.root/'lock.json';self.order=[]
        def add(name,data):
            url=URL+'/'+name;self.payloads[url]=data;self.order.append(url);return {'name':name,'browser_download_url':url,'digest':'sha256:'+sha(data),'size':len(data)}
        rows=[add(f'archive-{i}.tgz',f'fixture archive {i}'.encode()) for i in range(4)]
        rows.append(add('SHA256SUMS',''.join(f"{x['digest'][7:]}  {x['name']}\n" for x in rows).encode()))
        native=add('LICENSE',b'fixture license');native={'name':native['name'],'url':native['browser_download_url'],'sha256':native['digest'][7:],'size':native['size']}
        wheels=[]
        for i in range(4):
            w=add(f'wheel-{i}.whl',f'fixture wheel {i}'.encode());wheels.append({'filename':w['name'],'url':w['browser_download_url'],'sha256':w['digest'][7:],'size':w['size']})
        npm_bytes=io.BytesIO()
        with tarfile.open(fileobj=npm_bytes,mode='w:gz') as t:
            data=b'{"name":"npm","version":"12.2.3"}';info=tarfile.TarInfo('package/package.json');info.size=len(data);t.addfile(info,io.BytesIO(data))
        npm=add('npm-12.2.3.tgz',npm_bytes.getvalue());import base64
        sri='sha512-'+base64.b64encode(hashlib.sha512(npm_bytes.getvalue()).digest()).decode()
        self.spec.write_text(json.dumps({'archive_assets':rows,'native_root_license':native,'wheels':wheels,'npm':{'filename':npm['name'],'url':npm['browser_download_url'],'sha256':npm['digest'][7:],'integrity':sri}}))
    def tearDown(self):self.tmp.cleanup()
    def run_prepare(self,inject):
        log=[];seen={}
        def open_(url,timeout):
            self.assertEqual(timeout,90);self.assertIn(url,self.payloads);log.append(url);seen[url]=seen.get(url,0)+1
            if (url,seen[url]) in inject:raise http(503)[0]
            return io.BytesIO(self.payloads[url])
        out=self.root/'result';stderr=io.StringIO()
        with patch.object(m,'SPEC',self.spec),patch.object(m.urllib.request,'urlopen',side_effect=open_),patch.object(m.time,'sleep') as sleep,contextlib.redirect_stderr(stderr),contextlib.redirect_stdout(io.StringIO()):
            try:m.prepare(out)
            except Exception as e:return out,log,sleep.call_args_list,e,stderr.getvalue()
        return out,log,sleep.call_args_list,None,stderr.getvalue()
    def test_one_transient_retains_previous_verified_downloads_and_publishes(self):
        failed=self.order[1];out,log,sleeps,error,msg=self.run_prepare({(failed,1)})
        self.assertIsNone(error);self.assertEqual(log,self.order[:2]+[failed]+self.order[2:]);self.assertEqual(sleeps,[call(10)])
        self.assertTrue((out/'npm/package/package.json').is_file());self.assertEqual((out/'archives/archive-0.tgz').read_bytes(),self.payloads[self.order[0]])
        self.assertFalse(any(x.name.startswith('leindex-inputs-') for x in self.root.iterdir()));self.assertNotIn('DO_NOT_PRINT',msg)
    def test_second_distinct_503_refuses_shared_retry_and_cleans_all_staging(self):
        one,two=self.order[1],self.order[3];out,log,sleeps,error,msg=self.run_prepare({(one,1),(two,1)})
        self.assertIsInstance(error,ValueError);self.assertIn('archive-3.tgz',str(error));self.assertIn('retry budget exhausted',str(error))
        self.assertEqual(log,self.order[:2]+[one]+self.order[2:4]);self.assertEqual(sleeps,[call(10)]);self.assertFalse(out.exists())
        self.assertFalse(any(x.name.startswith('leindex-inputs-') for x in self.root.iterdir()));self.assertNotIn('DO_NOT_PRINT',msg)
    def test_verified_local_path_stays_offline(self):
        # Construct the tiny synthetic publication inputs in its normal local layout.
        source=self.root/'local';data=json.loads(self.spec.read_text());groups=[('archives',[(r['name'],r['browser_download_url']) for r in data['archive_assets']]),('native-root',[(data['native_root_license']['name'],data['native_root_license']['url'])]),('wheels',[(r['filename'],r['url']) for r in data['wheels']]),('npm',[(data['npm']['filename'],data['npm']['url'])])]
        for sub,rows in groups:
            (source/sub).mkdir(parents=True)
            for name,url in rows:(source/sub/name).write_bytes(self.payloads[url])
        out=self.root/'result'
        with patch.object(m,'SPEC',self.spec),patch.object(m.urllib.request,'urlopen') as request,patch.object(m.time,'sleep') as sleep,contextlib.redirect_stdout(io.StringIO()):m.prepare(out,source)
        request.assert_not_called();sleep.assert_not_called();self.assertTrue((out/'npm/package/package.json').is_file())

if __name__=='__main__':unittest.main(verbosity=2)
