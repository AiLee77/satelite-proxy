import { getNodeShareUri } from "../api";
import { useI18n } from "../i18n";
import { ShareQrModal } from "./ShareQrModal";

interface Props {
  nodeId: string;
  nodeName: string;
  onClose: () => void;
}

/** Share one node as a portable link plus a QR code of it. */
export function NodeShareModal({ nodeId, nodeName, onClose }: Props) {
  const { t } = useI18n();
  return (
    <ShareQrModal
      title={t("nodes.shareTitle")}
      heading={nodeName}
      loadText={() => getNodeShareUri(nodeId)}
      unsupportedText={t("nodes.shareUnsupported")}
      onClose={onClose}
    />
  );
}
