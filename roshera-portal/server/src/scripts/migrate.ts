import { loadConfig, loadEnvFile } from '../config.js';
import { openDatabase, runMigrations } from '../db/client.js';

loadEnvFile();
const config = loadConfig();
const database = openDatabase(config.databasePath);
runMigrations(database.db);
database.close();
console.log(`Database is up to date: ${config.databasePath}`);
