import unittest
import json
import struct
import tempfile
from pathlib import Path
from report import report

class TestReport(unittest.TestCase):
    def test_coverage(self):
        with tempfile.TemporaryDirectory() as tmp:
            d=Path(tmp)
            (d/'plan.json').write_text(json.dumps(dict(scenario='Direct',read={'read3':[0,1,2]},send=['send3'],seconds=1,target=95)))
            (d/'send3.csv').write_text('ready\n1000,4800,480\n')
            def packet(t,pos,flag,mask):
                return f'{t},{pos},480,{flag},{t*10000},'+(struct.pack('<H',mask)*10).hex()+'\n'
            (d/'read3.csv').write_text('ready\n'+packet(1010,0,0,0x555)+packet(1020,480,2,0))
            def run(idle,count):
                rows=[dict(start=1000)]+[dict(run=True,total=100,idle=idle,interval=250)]*count
                rows+=[dict(idx=1,pct=100-idle,unix=2000,sub=[100-idle]*4,workers=12),dict(idx=1,finish=2000,duration=1000)]
                (d/'load.jsonl').write_text(''.join(json.dumps(v)+'\n' for v in rows))
                report(d)
                return json.loads((d/'result.json').read_text())
            ok=run(0,4)
            self.assertEqual(ok['verdict'],'REVIEW_REQUIRED')
            self.assertEqual(ok['paths']['read3']['noMarkersMs'],10)
            self.assertEqual(ok['paths']['read3']['unobservedMs'],980)
            self.assertFalse(run(7,4)['validLoad'])
            self.assertFalse(run(0,3)['validLoad'])

if __name__=='__main__':unittest.main()
