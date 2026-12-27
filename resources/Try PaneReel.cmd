@echo off
setlocal
pushd "%~dp0" || exit /b 1
"%CD%\panereel.exe" --config "%CD%\panereel.kdl" validate
if errorlevel 1 (
  pause
  popd
  exit /b 1
)
start "" "%CD%\panereel.exe" --config "%CD%\panereel.kdl"
popd
