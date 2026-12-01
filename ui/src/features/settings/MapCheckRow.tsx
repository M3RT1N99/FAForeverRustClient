import { useCallback, useEffect, useState } from "react";
import { Button } from "../../design-system/Button";
import { StatusNotice } from "../../design-system/StatusNotice";
import { native, type MapCheck } from "../../ipc/native";
import { useTranslation } from "../../i18n/useTranslation";
import { SettingRow } from "./SettingControls";

/** How often the page asks how far the check is while it runs. */
const POLL_MS = 2000;

/**
 * A map generator test build's check of the generator on this device (the
 * shell's `android::map_check`): it makes the check's maps here, one at a time,
 * and compares every file with the one the desktop made. Shown only in a build
 * that has the check; what it found leaves the device through the share sheet.
 */
export function MapCheckRow() {
  const { t } = useTranslation();
  const [check, setCheck] = useState<MapCheck | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [sharing, setSharing] = useState(false);
  const refresh = useCallback(() => {
    void native.mapCheck().then(setCheck).catch((reason) => setProblem(String(reason)));
  }, []);
  useEffect(refresh, [refresh]);
  // It says nothing of itself: while it runs, or its map plays, the page asks.
  const running = (check?.running || check?.playing) ?? false;
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(refresh, POLL_MS);
    return () => window.clearInterval(timer);
  }, [running, refresh]);
  if (!check?.available) return null;

  const start = () => {
    setProblem(null);
    void native.mapCheckStart().then(refresh).catch((reason) => setProblem(String(reason)));
  };
  const stop = () => {
    void native.mapCheckStop().then(refresh).catch((reason) => setProblem(String(reason)));
  };
  const play = () => {
    setProblem(null);
    void native.mapCheckPlay().then(refresh).catch((reason) => {
      setProblem(String(reason));
      refresh();
    });
  };
  const share = () => {
    setProblem(null);
    setSharing(true);
    void native.shareMapCheck(t("settings.diagnostics.mapCheck.shareTitle"))
      .catch((reason) => setProblem(String(reason)))
      .finally(() => setSharing(false));
  };
  const shown = problem ?? check.problem;
  return (
    <>
      <SettingRow label={t("settings.diagnostics.mapCheck.title")} hint={t("settings.diagnostics.mapCheck.hint")}>
        <div className="settings-diagnostic-actions">
          {check.running ? (
            <Button onClick={stop}>{t("settings.diagnostics.mapCheck.stop")}</Button>
          ) : (
            <Button onClick={start}>{t("settings.diagnostics.mapCheck.start")}</Button>
          )}
          {!check.running && check.checked > 0 && (
            <Button onClick={share} disabled={sharing}>{t("settings.diagnostics.mapCheck.share")}</Button>
          )}
          {!check.running && check.kept && (
            <Button onClick={play} disabled={check.playing}>{t("settings.diagnostics.mapCheck.play")}</Button>
          )}
        </div>
      </SettingRow>
      {(check.running || check.checked > 0) && (
        <p className="settings-map-check" role="status">
          {t("settings.diagnostics.mapCheck.progress", {
            checked: check.checked,
            total: check.total,
            same: check.same,
            differ: check.differ,
            memory: check.memory,
            failed: check.failed,
          })}
          {check.current && (
            <>
              <br />
              {t("settings.diagnostics.mapCheck.current", { map: check.current })}
            </>
          )}
        </p>
      )}
      {check.play && <p className="settings-map-check" role="status">{check.play}</p>}
      {shown && (
        <StatusNotice tone="error" className="settings-inline-notice">
          {t("settings.diagnostics.mapCheck.failed", { reason: shown })}
        </StatusNotice>
      )}
    </>
  );
}
