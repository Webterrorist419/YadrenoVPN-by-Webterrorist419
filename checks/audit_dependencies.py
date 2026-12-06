"""Audit the installed application dependency closure using PyPI version advisories."""
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
import importlib.metadata as metadata
import json
from pathlib import Path
import sys
import urllib.request
try:
    from packaging.requirements import Requirement
except ImportError:
    from pip._vendor.packaging.requirements import Requirement

root = Path(__file__).resolve().parents[1]
pending = [Requirement(line) for line in (root/'requirements.txt').read_text().splitlines() if line and not line.startswith('#')]
packages, missing = {}, []
while pending:
    requirement = pending.pop()
    if requirement.marker and not requirement.marker.evaluate():
        continue
    key = requirement.name.lower().replace('_','-')
    if key in packages:
        continue
    try:
        package = metadata.distribution(requirement.name)
    except metadata.PackageNotFoundError:
        missing.append(requirement.name)
        continue
    packages[key] = package.version
    pending.extend(Requirement(item) for item in (package.requires or []))

def check(item):
    package, version = item
    url = f'https://pypi.org/pypi/{package}/{version}/json'
    try:
        with urllib.request.urlopen(url,timeout=12) as response:
            data = json.loads(response.read(4*1024*1024))
        return {'package':package,'version':version,'source':url,'vulnerabilities':data.get('vulnerabilities',[])}
    except Exception as error:
        return {'package':package,'version':version,'source':url,'error':type(error).__name__}

with ThreadPoolExecutor(max_workers=4) as executor:
    results = list(executor.map(check, sorted(packages.items())))
report = {'checked_at':datetime.now(timezone.utc).isoformat(),'database':'PyPI JSON version advisories',
          'scope':'Installed application requirements and active dependency closure on this test platform',
          'missing':missing,'results':results}
(root/'checks/dependency-audit.json').write_text(json.dumps(report,ensure_ascii=False,indent=2),encoding='utf-8')
findings = [item for item in results if item.get('vulnerabilities')]
errors = [item for item in results if item.get('error')]
print('Dependencies:',len(results),'advisory findings:',len(findings),'failed queries:',len(errors),'missing:',missing)
for item in findings+errors:
    print(item['package'],item.get('error') or [v.get('id') for v in item['vulnerabilities']])
raise SystemExit(bool(findings or errors or missing))
