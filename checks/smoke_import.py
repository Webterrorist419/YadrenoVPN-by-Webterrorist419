import sys, types, tempfile, pathlib, asyncio
config=types.ModuleType('config')
exec(pathlib.Path('config.py.example').read_text(encoding='utf-8'),config.__dict__)
config.BOT_TOKEN='123456789:TEST_TOKEN_IS_NOT_REAL_1234567890000'
config.ADMIN_IDS=[1]
config.INSTALLATION_LANGUAGE='en'
sys.modules['config']=config
from database import connection
with tempfile.TemporaryDirectory() as folder:
 connection.DB_PATH=pathlib.Path(folder)/'test.sqlite'
 from database.migrations import run_migrations
 run_migrations()
 from bot.handlers.admin import admin_router
 from web_api.app import create_app
 from web_api.settings import WebSettings
 app=create_app(WebSettings(False,19000,''))
 print('Admin import OK; web routes:',len(list(app.router.routes())))
 from runtime.application import initialize_core
 # Core bootstrap writes UI files, so import without running it here.
 print('Runtime import OK')
