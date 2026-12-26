@echo off
pushd "%~dp0"
"Drift.exe" --config "%~dp0drift.kdl" validate
if errorlevel 1 (
  pause
  popd
  exit /b 1
)
start "" "%~dp0Drift.exe" --config "%~dp0drift.kdl"
popd
