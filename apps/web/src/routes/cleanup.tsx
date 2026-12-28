import { CleanupPage } from "../features/cleanup/CleanupPage";

export type CleanupRouteProps = {
  onNavigate?: (href: string) => void;
};

export function CleanupRoute({ onNavigate }: CleanupRouteProps) {
  return <CleanupPage onBack={onNavigate ? () => onNavigate("/photos") : undefined} />;
}

export default CleanupRoute;
