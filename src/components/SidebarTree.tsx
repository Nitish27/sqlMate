import { useState, useMemo, useEffect } from 'react';
import { useDatabaseStore, SidebarItem, SidebarItemType } from '../store/databaseStore';
import { Layout, Eye, Code, FileCode, ChevronDown, ChevronRight, Search, Pin, PinOff, Settings, Plus } from 'lucide-react';
import type { CSSProperties } from 'react';
import { tableDisplayName } from '../utils/sqlIdentifiers';
import { ALL_SCHEMAS, chooseSidebarSchema, sidebarEntries, sidebarSchemas as schemasIn } from '../utils/sidebarSchemas';
import { RoutineDefinitionDialog, type RoutineDefinitionTarget } from './RoutineDefinitionDialog';
import { isReadOnlyPreview } from '../utils/connectionTypes';
import { structureEditSupport } from '../utils/structureEdits';

type TreeObject = SidebarItem & { label?: string };
const pinKey = (item: SidebarItem) => item.routine
  ? JSON.stringify([item.routine.database, item.name, item.routine.arguments])
  : item.name;

interface TreeItemProps {
  item: TreeObject;
  onClick: (item: TreeObject, trigger: HTMLButtonElement) => void;
  onPin: (itemName: string) => void;
  isPinned: boolean;
  isActive: boolean;
  textStyle: CSSProperties;
  rowStyle: CSSProperties;
}

const TreeItem = ({ item, onClick, onPin, isPinned, isActive, textStyle, rowStyle }: TreeItemProps) => {
  const Icon = item.item_type === 'Table' ? Layout : item.item_type === 'View' ? Eye : item.item_type === 'Function' ? Code : FileCode;
  const label = item.label ?? item.name;
  const canOpen = item.item_type === 'Table' || item.item_type === 'View' || Boolean(item.routine);

  return (
    <div 
      className={`group flex items-center gap-2 px-6 py-1 text-[11px] transition-colors ${
        isActive 
          ? 'bg-accent/20 text-accent font-medium' 
          : 'text-text-secondary hover:bg-surface hover:text-text-primary'
      }`}
      style={rowStyle}
    >
      <button
        type="button"
        disabled={!canOpen}
        onClick={event => onClick(item, event.currentTarget)}
        title={label}
        aria-haspopup={item.routine ? 'dialog' : undefined}
        className="flex min-w-0 flex-1 items-center gap-2 rounded-sm text-left focus-visible:outline focus-visible:outline-accent"
      >
        <Icon size={12} className={`shrink-0 ${isActive ? 'text-accent opacity-100' : 'opacity-50 group-hover:opacity-100'}`} />
        <span className="truncate" style={textStyle}>{label}</span>
      </button>
      <button 
        type="button"
        onClick={() => onPin(pinKey(item))}
        className={`opacity-0 group-hover:opacity-100 focus-visible:opacity-100 p-0.5 hover:text-accent transition-all ${isPinned ? 'opacity-100 text-accent' : ''}`}
        title={isPinned ? "Unpin from top" : "Pin to top"}
      >
        {isPinned ? <PinOff size={10} /> : <Pin size={10} />}
      </button>
    </div>
  );
};

interface TreeSectionProps {
  title: string;
  items: TreeObject[];
  isOpen: boolean;
  onToggle: () => void;
  onItemClick: (item: TreeObject, trigger: HTMLButtonElement) => void;
  onPin: (itemName: string) => void;
  pinnedItems: string[];
  activeItemName: string | null;
  headerStyle: CSSProperties;
  itemTextStyle: CSSProperties;
  itemRowStyle: CSSProperties;
}

const TreeSection = ({
  title,
  items,
  isOpen,
  onToggle,
  onItemClick,
  onPin,
  pinnedItems,
  activeItemName,
  headerStyle,
  itemTextStyle,
  itemRowStyle,
}: TreeSectionProps) => {
  if (items.length === 0) return null;

  return (
    <div className="mb-2">
      <button 
        onClick={onToggle}
        aria-expanded={isOpen}
        className="w-full flex items-center gap-1.5 px-3 py-1 text-[10px] font-bold text-text-muted hover:text-text-primary uppercase tracking-wider group"
        style={headerStyle}
      >
        {isOpen ? <ChevronDown size={10} /> : <ChevronRight size={10} />}
        <span>{title} ({items.length})</span>
      </button>
      
      {isOpen && (
        <div className="mt-0.5">
          {items.map(item => (
            <TreeItem 
              key={JSON.stringify([item.name, item.item_type, item.routine?.oid])}
              item={item} 
              onClick={onItemClick} 
              onPin={onPin}
              isPinned={pinnedItems.includes(pinKey(item))}
              isActive={!item.routine && activeItemName === item.name}
              textStyle={itemTextStyle}
              rowStyle={itemRowStyle}
            />
          ))}
        </div>
      )}
    </div>
  );
};

export const SidebarTree = () => {
  const { 
    selectedConnectionId, 
    sidebarItems, 
    sidebarErrors,
    savedConnections,
    sidebarSettings, 
    toggleSidebarSetting,
    sidebarSchemas: chosenSchemas,
    setSidebarSchema,
    pinnedItems, 
    togglePinnedItem,
    sidebarSearchTerm,
    setSidebarSearchTerm,
    openTab,
    activeDatabase,
    activeTable,
    showDbName,
    setShowDbName,
    showConnectionName,
    setShowConnectionName,
    fetchSidebarItems,
    appearanceSettings,
  } = useDatabaseStore();

  useEffect(() => {
    if (selectedConnectionId) {
      fetchSidebarItems(selectedConnectionId);
    }
  }, [selectedConnectionId, fetchSidebarItems]);

  const [openSections, setOpenSections] = useState<Record<string, boolean>>({
    Table: true,
    View: true,
    Function: false,
    Procedure: false,
    Pinned: true
  });

  const [settingsOpen, setSettingsOpen] = useState(false);
  const [routineTarget, setRoutineTarget] = useState<RoutineDefinitionTarget | null>(null);
  const openAiPreferences = useDatabaseStore(state => state.openAiPreferences);
  const sidebarAppearance = appearanceSettings.sidebars;
  const sectionHeaderStyle = useMemo<CSSProperties>(() => ({
    fontFamily: sidebarAppearance.fontFamily,
    fontSize: `${Math.max(sidebarAppearance.fontSize - 2, 10)}px`,
    paddingTop: `${Math.max(Math.round(sidebarAppearance.itemPadding / 2), 4)}px`,
    paddingBottom: `${Math.max(Math.round(sidebarAppearance.itemPadding / 2), 4)}px`,
  }), [sidebarAppearance.fontFamily, sidebarAppearance.fontSize, sidebarAppearance.itemPadding]);
  const itemTextStyle = useMemo<CSSProperties>(() => ({
    fontFamily: sidebarAppearance.fontFamily,
    fontSize: `${sidebarAppearance.fontSize}px`,
  }), [sidebarAppearance.fontFamily, sidebarAppearance.fontSize]);
  const itemRowStyle = useMemo<CSSProperties>(() => ({
    paddingTop: `${Math.max(sidebarAppearance.itemPadding - 2, 4)}px`,
    paddingBottom: `${Math.max(sidebarAppearance.itemPadding - 2, 4)}px`,
  }), [sidebarAppearance.itemPadding]);
  const inputStyle = useMemo<CSSProperties>(() => ({
    fontFamily: sidebarAppearance.fontFamily,
    fontSize: `${sidebarAppearance.fontSize}px`,
  }), [sidebarAppearance.fontFamily, sidebarAppearance.fontSize]);
  const currentSettings = selectedConnectionId ? sidebarSettings[selectedConnectionId] : null;

  const databaseType = savedConnections.find(connection => connection.id === selectedConnectionId)?.type;
  const schemas = useMemo(
    () => selectedConnectionId && databaseType ? schemasIn(sidebarItems[selectedConnectionId] || [], databaseType) : [],
    [sidebarItems, selectedConnectionId, databaseType],
  );
  const chosenSchema = selectedConnectionId && databaseType
    ? chooseSidebarSchema(chosenSchemas[selectedConnectionId], schemas, databaseType)
    : ALL_SCHEMAS;

  const currentItems = useMemo(() => {
    if (!selectedConnectionId) return [];
    const loaded = sidebarItems[selectedConnectionId] || [];
    let items: TreeObject[] = databaseType
      ? sidebarEntries(loaded, databaseType, chosenSchema, sidebarSearchTerm)
      : loaded.filter(item => item.name.toLowerCase().includes(sidebarSearchTerm.toLowerCase()));

    // Apply settings filters
    if (currentSettings && !currentSettings.showFunctions) {
      items = items.filter(i => i.item_type !== 'Function' && i.item_type !== 'Procedure');
    }
    return items;
  }, [sidebarItems, databaseType, selectedConnectionId, chosenSchema, sidebarSearchTerm, currentSettings]);

  const sections = useMemo(() => {
    const grouped = {
      Table: [] as TreeObject[],
      View: [] as TreeObject[],
      Function: [] as TreeObject[],
      Procedure: [] as TreeObject[],
      Pinned: [] as TreeObject[]
    };

    const pinnedNames = pinnedItems[selectedConnectionId || ''] || [];
    
    currentItems.forEach(item => {
      if (pinnedNames.includes(pinKey(item))) {
        grouped.Pinned.push(item);
      }
      grouped[item.item_type as SidebarItemType].push(item);
    });

    return grouped;
  }, [currentItems, pinnedItems, selectedConnectionId]);

  const handleItemClick = (item: TreeObject, trigger: HTMLButtonElement) => {
    if (!selectedConnectionId) return;
    
    if (item.item_type === 'Table' || item.item_type === 'View') {
      openTab({
        type: 'table',
        title: tableDisplayName(item.name, savedConnections.find(connection => connection.id === selectedConnectionId)?.type),
        tableName: item.name,
        connectionId: selectedConnectionId,
        database: activeDatabase || undefined,
        viewMode: 'data'
      });
    } else if (item.routine && item.schema) {
      setRoutineTarget({
        connectionId: selectedConnectionId,
        expectedDatabase: item.routine.database,
        schema: item.schema,
        oid: item.routine.oid,
        label: item.label ?? item.name,
        kind: item.item_type,
        trigger,
      });
    }
  };

  const toggleSection = (section: string) => {
    setOpenSections(prev => ({ ...prev, [section]: !prev[section] }));
  };

  if (!selectedConnectionId) {
    return (
      <div className="flex-1 flex items-center justify-center p-8 text-center text-text-muted italic text-xs">
        Select a connection to browse objects
      </div>
    );
  }

  const selectedConnection = savedConnections.find(connection => connection.id === selectedConnectionId);
  const canCreateTable = !!selectedConnection && !isReadOnlyPreview(selectedConnection.type)
    && selectedConnection.safetyMode !== 'Safe' && structureEditSupport(selectedConnection.type, 'create_table');
  const loadError = sidebarErrors[selectedConnectionId];
  const isInitialLoad = !sidebarItems[selectedConnectionId] && !loadError;

  return (
    <div className="flex-1 flex flex-col min-h-0 bg-background relative">
      {routineTarget && <RoutineDefinitionDialog target={routineTarget} onClose={() => setRoutineTarget(null)} />}
      <div className="flex items-center gap-1 p-2">
        <div className="relative min-w-0 flex-1">
          <Search size={12} className="absolute left-2 top-1/2 -translate-y-1/2 text-text-muted" />
          <input
            type="text"
            placeholder="Search database objects..."
            aria-label="Search database objects"
            value={sidebarSearchTerm}
            onChange={(e) => setSidebarSearchTerm(e.target.value)}
            autoComplete="off"
            autoCorrect="off"
            autoCapitalize="none"
            spellCheck={false}
            className="w-full bg-surface border border-border-strong rounded px-8 py-1.5 text-[11px] text-text-primary focus:outline-none focus:border-accent/50 placeholder:text-text-muted/50"
            style={inputStyle}
          />
        </div>
        {canCreateTable && (
          <button type="button" aria-label="New table" title="New table…"
            onClick={() => openTab({ type: 'new_table', title: 'New table', connectionId: selectedConnectionId })}
            className="shrink-0 rounded border border-border-strong bg-surface p-1.5 text-text-muted hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent">
            <Plus size={12} />
          </button>
        )}
      </div>

      <div className="flex-1 overflow-y-auto overflow-x-hidden py-2 custom-scrollbar">
        {loadError ? (
          <div className="px-3 py-2 text-xs">
            <div role="alert">
              <div className="font-medium text-text-primary">Could not load database objects</div>
              <p className="mt-1 break-words text-text-secondary">{loadError}</p>
            </div>
            <button
              type="button"
              onClick={() => void fetchSidebarItems(selectedConnectionId)}
              className="mt-2 rounded border border-border-strong px-2 py-1 text-accent hover:bg-surface"
            >
              Retry
            </button>
          </div>
        ) : currentItems.length === 0 && (
          <p role="status" className="px-3 py-2 text-xs text-text-secondary">
            {isInitialLoad ? 'Loading database objects...' : sidebarSearchTerm ? 'No matching objects.' : 'No database objects to show.'}
          </p>
        )}
        <TreeSection 
          title="Pinned" 
          items={sections.Pinned} 
          isOpen={openSections.Pinned}
          onToggle={() => toggleSection('Pinned')}
          onItemClick={handleItemClick}
          onPin={(name) => togglePinnedItem(selectedConnectionId, name)}
          pinnedItems={pinnedItems[selectedConnectionId] || []}
          activeItemName={activeTable}
          headerStyle={sectionHeaderStyle}
          itemTextStyle={itemTextStyle}
          itemRowStyle={itemRowStyle}
        />

        {sections.Pinned.length > 0 && <div className="mx-3 h-[1px] bg-border my-2" />}

        <TreeSection 
          title="Tables" 
          items={sections.Table} 
          isOpen={openSections.Table}
          onToggle={() => toggleSection('Table')}
          onItemClick={handleItemClick}
          onPin={(name) => togglePinnedItem(selectedConnectionId, name)}
          pinnedItems={pinnedItems[selectedConnectionId] || []}
          activeItemName={activeTable}
          headerStyle={sectionHeaderStyle}
          itemTextStyle={itemTextStyle}
          itemRowStyle={itemRowStyle}
        />

        <TreeSection 
          title="Views" 
          items={sections.View} 
          isOpen={openSections.View}
          onToggle={() => toggleSection('View')}
          onItemClick={handleItemClick}
          onPin={(name) => togglePinnedItem(selectedConnectionId, name)}
          pinnedItems={pinnedItems[selectedConnectionId] || []}
          activeItemName={activeTable}
          headerStyle={sectionHeaderStyle}
          itemTextStyle={itemTextStyle}
          itemRowStyle={itemRowStyle}
        />

        <TreeSection 
          title="Functions" 
          items={sections.Function} 
          isOpen={openSections.Function}
          onToggle={() => toggleSection('Function')}
          onItemClick={handleItemClick}
          onPin={(name) => togglePinnedItem(selectedConnectionId, name)}
          pinnedItems={pinnedItems[selectedConnectionId] || []}
          activeItemName={activeTable}
          headerStyle={sectionHeaderStyle}
          itemTextStyle={itemTextStyle}
          itemRowStyle={itemRowStyle}
        />

        <TreeSection 
          title="Procedures" 
          items={sections.Procedure} 
          isOpen={openSections.Procedure}
          onToggle={() => toggleSection('Procedure')}
          onItemClick={handleItemClick}
          onPin={(name) => togglePinnedItem(selectedConnectionId, name)}
          pinnedItems={pinnedItems[selectedConnectionId] || []}
          activeItemName={activeTable}
          headerStyle={sectionHeaderStyle}
          itemTextStyle={itemTextStyle}
          itemRowStyle={itemRowStyle}
        />
      </div>

      {/* Bottom Settings Bar */}
      <div className="mt-auto border-t border-border bg-background p-1.5 flex items-center justify-between gap-2">
        <button 
          onClick={() => setSettingsOpen(!settingsOpen)}
          className={`p-1.5 rounded hover:bg-surface transition-colors ${settingsOpen ? 'text-accent' : 'text-text-muted'}`}
          title="Sidebar Settings"
        >
          <Settings size={14} />
        </button>
        {schemas.length > 0 && (
          <select
            aria-label="Schema"
            title="Schema shown in the sidebar"
            value={chosenSchema}
            onChange={event => setSidebarSchema(selectedConnectionId, event.target.value)}
            className="min-w-0 max-w-[70%] truncate rounded border border-border bg-surface px-2 py-1 text-[11px] text-text-primary outline-none focus-visible:border-accent"
          >
            {schemas.map(schema => <option key={schema} value={schema}>{schema}</option>)}
            <option value={ALL_SCHEMAS}>All schemas</option>
          </select>
        )}
        
        {settingsOpen && (
          <div className="absolute bottom-10 left-2 w-56 bg-surface border border-border-strong rounded-md shadow-2xl z-50 py-2 animate-in slide-in-from-bottom-2 duration-150">
            <button onClick={() => { setSettingsOpen(false); openAiPreferences(); }} className="w-full px-3 py-2 text-left text-[11px] text-text-primary hover:bg-hover">AI providers &amp; keys</button>
            <div className="mx-2 h-[1px] bg-border-strong my-1" />
            <div className="px-3 py-1 text-[10px] font-bold text-text-muted uppercase tracking-wider mb-1">Display Settings</div>
            
            <label className="flex items-center gap-2 px-3 py-1.5 hover:bg-hover cursor-pointer text-[11px] text-text-primary">
              <input 
                type="checkbox" 
                checked={showConnectionName} 
                onChange={(e) => setShowConnectionName(e.target.checked)}
                className="rounded border-border-strong bg-background text-accent focus:ring-accent"
              />
              Show Connection Name
            </label>
            
            <label className="flex items-center gap-2 px-3 py-1.5 hover:bg-hover cursor-pointer text-[11px] text-text-primary">
              <input 
                type="checkbox" 
                checked={showDbName} 
                onChange={(e) => setShowDbName(e.target.checked)}
                className="rounded border-border-strong bg-background text-accent focus:ring-accent"
              />
              Show Database Name
            </label>

            <div className="mx-2 h-[1px] bg-border-strong my-1" />
            <div className="px-3 py-1 text-[10px] font-bold text-text-muted uppercase tracking-wider mb-1">Object Visibility</div>

            <label className="flex items-center gap-2 px-3 py-1.5 hover:bg-hover cursor-pointer text-[11px] text-text-primary">
              <input 
                type="checkbox" 
                checked={currentSettings?.showFunctions || false} 
                onChange={() => toggleSidebarSetting(selectedConnectionId, 'showFunctions')}
                className="rounded border-border-strong bg-background text-accent focus:ring-accent"
              />
              Show Functions
            </label>

            <label className="flex items-center gap-2 px-3 py-1.5 hover:bg-hover cursor-pointer text-[11px] text-text-primary">
              <input 
                type="checkbox" 
                checked={currentSettings?.showRecent || false} 
                onChange={() => toggleSidebarSetting(selectedConnectionId, 'showRecent')}
                className="rounded border-border-strong bg-background text-accent focus:ring-accent"
              />
              Show Recent
            </label>

            <label className="flex items-center gap-2 px-3 py-1.5 hover:bg-hover cursor-pointer text-[11px] text-text-primary">
              <input 
                type="checkbox" 
                checked={currentSettings?.showSystem || false} 
                onChange={() => toggleSidebarSetting(selectedConnectionId, 'showSystem')}
                className="rounded border-border-strong bg-background text-accent focus:ring-accent"
              />
              Show System Schemas
            </label>
          </div>
        )}
      </div>
    </div>
  );
};
