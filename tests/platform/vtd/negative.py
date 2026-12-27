"""Check the replay validator against altered copies of a real trace."""
from pathlib import Path
import sys

sys.dont_write_bytecode = True
from run import check, parse, replay  # noqa: E402


def negative(report):
    summary = replay(report)
    lines = summary['runs']['slot7']['records']
    text = 'GLENDA:ROOT\n' + '\n'.join(lines) + '\n'
    parse('slot7', text)
    failures = {
        'wrong-requester': text.replace('sid=56', 'sid=104'),
        'missing-root': text.replace('GLENDA:ROOT', ''),
        'narrow-address': text.replace('aw=39', 'aw=30'),
        'invalid-cap': text.replace(lines[0].split()[4], 'cap=0x0'),
        'missing-default-deny': text.replace(lines[2], '', 1),
        'duplicate': text.replace(lines[2], lines[2] + '\n' + lines[2], 1),
        'wrong-guard': text.replace(lines[4], lines[3]),
        'wrong-direction': text.replace('read=1', 'read=0'),
        'wrong-reason': text.replace('reason=6', 'reason=2'),
        'overflow': text.replace('status=0x2', 'status=0x3'),
        'same-backing': text.replace('page=10', 'page=9'),
        'non-idle': text.replace('bme=0', 'bme=1'),
        'production-capability': text.replace('kind5=0', 'kind5=1'),
        'disabled-translation': text.replace('te=1', 'te=0'),
        'missing-detach': text.replace('detached=1', 'detached=0'),
        'bad-canary': text.replace('guard=clean', 'guard=dirty'),
        'boot-failure': text + 'GLENDA:FAIL\n',
        'missing-ticket': text.replace('tickets=8', 'tickets=7'),
        'missing-sync': text.replace('sync=8', 'sync=7'),
        'leaked-fault': text.replace('resolved=6', 'resolved=5'),
        'missing-end': text.replace(lines[-1], ''),
    }
    for name, altered in failures.items():
        check(altered != text, 'ineffective mutation ' + name)
        try:
            parse('slot7', altered)
        except RuntimeError:
            continue
        raise RuntimeError('accepted ' + name)
    for case in ('no-dmar', 'no-device', 'width48'):
        try:
            parse(case, text)
        except RuntimeError:
            continue
        raise RuntimeError('accepted activation for ' + case)
    print('rejected', len(failures) + 3)


if __name__ == '__main__':
    negative(Path(sys.argv[1]))
