"""Run with uv from the repository root. Only use synthetic data."""
import csv
import hashlib
import re
import sqlite3
import tempfile
import wave
from pathlib import Path

root = Path('.local-notes/phase0/baseline')
root.mkdir(parents=True, exist_ok=True)
def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

with (root / 'ledger.tsv').open('w') as stream:
    rows = csv.writer(stream, delimiter='\t')
    rows.writerow(['source', 'sha256', 'decision', 'planned owner', 'verification', 'mac new', 'win new'])
    def row(path, owner, test, detail='', decision='保留'):
        rows.writerow([str(path) + detail, digest(path), decision, owner, test, '待迁移', '待迁移'])
    lib = Path('src-tauri/src/lib.rs')
    # Conditional compilation attributes also contain square brackets.
    handlers = lib.read_text().split('generate_handler![')[1].split('])')[0]
    for module, name in re.findall(r'commands::(\w+)::(\w+)', handlers):
        ready = name in ('main_window_ready', 'hud_ready')
        row(Path(f'src-tauri/src/commands/{module}.rs'), 'voicex-gpui/bridge' if ready else f'voicex-core/actions/{module}',
            '快照晚订阅和重建' if ready else f'{module} 参数、错误与副作用', '::'+name, '合并到宿主就绪' if ready else '保留')
    for path in sorted(Path('src').rglob('*.spec.ts')):
        row(path, 'voicex-gpui/tests' if path.parts[1] in ['hud','i18n'] else 'voicex-core/tests',
            ', '.join(re.findall(r'export (?:async )?function (\w+)', path.read_text())))
    for path in sorted(Path('src/shared').glob('*.json')):
        row(path, 'voicex-core/resources', '逐字节校验、Rust 构建和反序列化')
    for name,owner,test in [
        ("crates/voicex-desktop/provider-probe.ogg","voicex-core/resources","样音解码与加载"),
        ('src-tauri/build.rs','src-tauri/build.rs','旧版构建和听写模板'),
        ('crates/voicex-desktop/build.rs','voicex-desktop/build.rs','proto 和朗读模板'),
        ('crates/voicex-desktop/proto','voicex-desktop/proto','重新生成和编译'),
        ('src-tauri/icons','voicex-gpui/resources','安装与托盘加载'),
        ('crates/voicex-desktop/vendor','voicex-desktop/vendor','锁文件、双端链接与权限'),
        ('src-tauri/resources','voicex-core/resources','运行时定位、探测和动态装载'),
        ('src-tauri/binaries','voicex-core/resources','签名、无开发环境执行'),
        ('src-tauri/tauri.conf.json','voicex-gpui/packaging','身份、打包和回退'),
        ('scripts','scripts','构建、样音、CLI、模型及安装'),
        ('.github/workflows','.github/workflows','独立测试和发布任务'),
        ('src-tauri/src/bin','voicex-core/src/bin','--help 和隔离样例'),
        ('src-tauri/src/tray.rs','voicex-gpui/tray','菜单及激活策略'),
        ('src/App.vue','voicex-gpui/shell','启动、路由、权限及通知'),
        ('src/permission-guide','voicex-gpui/permission_window','撤权和重启'),
        ('src-tauri/src/lib.rs','voicex-gpui/main','启动、单实例、退出与托盘就绪'),
        ('src-tauri/src/hotkey','voicex-core/hotkey','按下、松开、IME 及失焦'),
        ('crates/voicex-desktop/src/selection','voicex-desktop/selection','取消、迟到恢复和权限丢失'),
        ('crates/voicex-desktop/src/injector','voicex-desktop/injector','目标变化、剪贴板归属和拒绝粘贴'),
        ('src-tauri/src/services','voicex-core/services','消息顺序、设备释放及关闭'),
        ('src-tauri/src/hud','voicex-gpui/platform','隐藏、唤醒、焦点与透传'),
        ('src/hud','voicex-gpui/hud','会话、错误、电平与字幕回放'),
    ]:
        p = Path(name)
        for path in sorted(p.rglob('*')) if p.is_dir() else [p]:
            # Frontend specs already have a dedicated entry with their exported checks.
            if path.is_file() and not (path.parts[0] == 'src' and path.name.endswith('.spec.ts')):
                row(path, owner, test)
    for p in sorted(Path('src-tauri/src').rglob('*.rs')):
        for event in sorted(set(re.findall(r'"([a-z_]+:[a-z_-]+)"',p.read_text()))):
            if event.startswith(('state:', 'hud:', 'update:', 'sync:', 'sync_v2:', 'tts:', 'audio:', 'asr:', 'local-models:', 'permissions:', 'input:', 'history:')):
                row(p,'voicex-gpui/bridge','核对发送端及订阅时序','#'+event)
    for p in sorted(list(Path('src').rglob('*.ts')) + list(Path('src').rglob('*.vue'))):
        for event in sorted(set(re.findall(r'''(?<![.\w])(?:listen|add)(?:<[^()]*?>)?\(\s*["']([\w:-]+)["']''', p.read_text()))):
            row(p, 'voicex-gpui/bridge', '订阅晚到、窗口重建及取消', '#'+event)

# Round trip a relative recording reference and PCM through an online SQLite backup.
with tempfile.TemporaryDirectory(dir=root) as folder:
    p = Path(folder)
    source = p / 'source'
    restored = p / 'restored'
    source.mkdir()
    restored.mkdir()
    with wave.open(str(source / 'probe.wav'), 'wb') as audio:
        audio.setparams((1, 2, 16000, 0, 'NONE', ''))
        audio.writeframes(b'\x00\x01\x00\xff' * 8000)
    a = sqlite3.connect(source / 'test.sqlite')
    a.execute("create table fixture(path text)")
    a.execute("insert into fixture values ('probe.wav')")
    a.commit()
    b = sqlite3.connect(restored / 'test.sqlite')
    a.backup(b)
    a.close()
    b.close()
    (restored / 'probe.wav').write_bytes((source / 'probe.wav').read_bytes())
    db = sqlite3.connect(f'file:{restored}/test.sqlite?mode=ro', uri=True)
    assert db.execute('pragma integrity_check').fetchone() == ('ok',)
    name, = db.execute('select path from fixture').fetchone()
    db.close()
    with wave.open(str(restored / name)) as audio:
        assert audio.readframes(16000) == b'\x00\x01\x00\xff' * 8000
    print('synthetic SQLite integrity_check ok, referenced WAV reopened, 16000 frames verified', digest(restored / name))
